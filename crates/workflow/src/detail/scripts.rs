//! The detail probe scripts: reviewed text of this crate, one snippet per
//! kind, never built from input. A user-level probe is the helpers, the
//! node's quoted `export SV_DETAIL_*` lines, then the snippets of its
//! kinds. Each runs with `set +e`: a missing tool prints less, never stops
//! the batch. Values are cut to 200 bytes and percent-encoded by `sv_line`.

use super::{DetailKind, DetailTarget};

/// The helpers every probe script starts with, as a literal so the root
/// script can include them too: `sv_enc` percent-encodes one value (bytes
/// outside a safe set, after cutting it to 200 bytes); `sv_line <kind>
/// <key> <value> ...` prints one `SV_DETAIL` line, leaving out empty values;
/// `sv_containers` lists the compose project's containers.
macro_rules! helpers {
    () => {
        r#"export LC_ALL=C
set +e
sv_enc() {
  local s=${1:0:200} out= c n i
  for ((i = 0; i < ${#s} && ${#out} < 300; i++)); do
    c=${s:i:1}
    case $c in
      [A-Za-z0-9._~/:@+,-]) out+=$c ;;
      *) printf -v n '%d' "'$c"; [ "$n" -lt 0 ] && n=$((n + 256)); printf -v c '%%%02X' "$n"; out+=$c ;;
    esac
  done
  printf '%s' "$out"
}
sv_line() {
  local line="SV_DETAIL $1"
  shift
  while [ $# -ge 2 ]; do
    [ -n "$2" ] && line+=" $1=$(sv_enc "$2")"
    shift 2
  done
  printf '%s\n' "$line"
}
sv_containers() {
  # $1: the kind to print as. Reads the project's containers as the
  # signed-in user; says so when that user may not talk to Docker.
  [ -n "${SV_DETAIL_PROJECT:-}" ] || return 0
  command -v docker >/dev/null 2>&1 || { sv_line "$1" docker missing; return 0; }
  local list
  list=$(docker ps -a --filter "label=com.docker.compose.project=$SV_DETAIL_PROJECT" \
    --format $'{{.Names}}\t{{.Image}}\t{{.State}}\t{{.Status}}\t{{.Ports}}' 2>/dev/null) \
    || { sv_line "$1" docker "no access"; return 0; }
  printf '%s\n' "$list" | head -n 20 | while IFS=$'\t' read -r name image state status ports; do
    [ -n "$name" ] || continue
    case $status in
      *'(healthy)'*) health=healthy ;;
      *'(unhealthy)'*) health=unhealthy ;;
      *'(health: starting)'*) health=starting ;;
      *) health= ;;
    esac
    if [ "$1" = service ]; then
      sv_line service container "$name" state "$state" health "$health"
    else
      sv_line container name "$name" image "$image" state "$state" health "$health" status "$status" ports "$ports"
    fi
  done
}
"#
    };
}

const HELPERS: &str = helpers!();

const SERVICE: &str = r#"if [ -n "${SV_DETAIL_UNIT:-}" ] && command -v systemctl >/dev/null 2>&1; then
  show=$(systemctl show -p ActiveState -p SubState -p ActiveEnterTimestamp -p MainPID -p MemoryCurrent -p NRestarts -- "$SV_DETAIL_UNIT" 2>/dev/null)
  sv_val() { printf '%s\n' "$show" | sed -n "s/^$1=//p" | head -n 1; }
  sv_line service unit "$SV_DETAIL_UNIT" active "$(sv_val ActiveState)" sub "$(sv_val SubState)" \
    since "$(sv_val ActiveEnterTimestamp)" pid "$(sv_val MainPID)" memory "$(sv_val MemoryCurrent)" \
    restarts "$(sv_val NRestarts)"
fi
sv_containers service
"#;

/// Sockets of the unit's processes when the signed-in user can tell them
/// (`ss -p` shows only what it may see), else each port setting with
/// whether something listens on it.
const PORTS: &str = r#"pids=
if [ -n "${SV_DETAIL_UNIT:-}" ] && command -v systemctl >/dev/null 2>&1; then
  cg=$(systemctl show -p ControlGroup --value -- "$SV_DETAIL_UNIT" 2>/dev/null)
  [ -n "$cg" ] && [ -r "/sys/fs/cgroup$cg/cgroup.procs" ] && pids=$(head -n 50 "/sys/fs/cgroup$cg/cgroup.procs" 2>/dev/null)
  main=$(systemctl show -p MainPID --value -- "$SV_DETAIL_UNIT" 2>/dev/null)
  [ "${main:-0}" != 0 ] && pids="$pids $main"
fi
told=
if [ -n "${pids// /}" ] && command -v ss >/dev/null 2>&1; then
  told=$(for proto in tcp udp; do
    flags=-ltnpH; [ "$proto" = udp ] && flags=-lunpH
    ss "$flags" 2>/dev/null | head -n 200 | while read -r _ _ _ laddr _ proc; do
      for p in $pids; do
        case $proc in *"pid=$p,"*) sv_line ports proto "$proto" addr "${laddr%:*}" port "${laddr##*:}" listening yes; break ;; esac
      done
    done
  done | sort -u | head -n 20)
fi
if [ -n "$told" ]; then
  printf '%s\n' "$told"
else
  for p in ${SV_DETAIL_PORTS:-}; do
    case $p in '' | *[!0-9]*) continue ;; esac
    if ! command -v ss >/dev/null 2>&1; then
      sv_line ports port "$p" listening unknown
      continue
    fi
    on=
    [ -n "$(ss -ltnH "sport = :$p" 2>/dev/null | head -n 1)" ] && on=tcp
    [ -n "$(ss -lunH "sport = :$p" 2>/dev/null | head -n 1)" ] && on=${on:+$on,}udp
    if [ -n "$on" ]; then sv_line ports port "$p" proto "$on" listening yes; else sv_line ports port "$p" listening no; fi
  done
fi
"#;

const CONTAINER: &str = "sv_containers container\n";

/// Asks the database whether it answers, never with a password: no option
/// file is read, no password variable is passed on.
const DB: &str = r#"case ${SV_DETAIL_MODULE:-} in
  database.postgresql)
    v=
    [ -d /usr/lib/postgresql ] && v=$(ls -1 /usr/lib/postgresql 2>/dev/null | grep -E '^[0-9]+$' | sort -n | tail -n 1)
    [ -z "$v" ] && v=$(ls -1d /usr/pgsql-* 2>/dev/null | sed 's/.*-//' | grep -E '^[0-9]+$' | sort -n | tail -n 1)
    r=unknown
    # PGDG's packages for the RHEL family keep the tools out of PATH.
    ready=$(command -v pg_isready 2>/dev/null || true)
    if [ -z "$ready" ] && [ -n "$v" ]; then
      for p in "/usr/pgsql-$v/bin/pg_isready" "/usr/lib/postgresql/$v/bin/pg_isready"; do
        if [ -x "$p" ]; then ready=$p; break; fi
      done
    fi
    if [ -n "$ready" ]; then
      rc=0
      env -u PGPASSWORD PGPASSFILE=/dev/null timeout 5 "$ready" -q -t 3 || rc=$?
      case $rc in 0) r=yes ;; 1) r=rejecting ;; 2) r=no ;; esac
    fi
    sv_line db engine postgresql version "$v" ready "$r" ;;
  database.mariadb)
    admin=$(command -v mariadb-admin || command -v mysqladmin)
    r=unknown
    if [ -n "$admin" ]; then
      if env -u MYSQL_PWD timeout 5 "$admin" --no-defaults --connect-timeout=3 ping >/dev/null 2>&1; then r=yes; else r=no; fi
    fi
    v=$( { mariadbd --version || /usr/sbin/mariadbd --version || /usr/sbin/mysqld --version; } 2>/dev/null | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | head -n 1)
    sv_line db engine mariadb version "$v" ready "$r" ;;
  database.redis | database.valkey)
    engine=${SV_DETAIL_MODULE#database.}
    cli=redis-cli; server=redis-server
    if [ "$engine" = valkey ] && command -v valkey-cli >/dev/null 2>&1; then cli=valkey-cli; server=valkey-server; fi
    port=${SV_DETAIL_PORTS%% *}
    r=unknown auth=
    if command -v "$cli" >/dev/null 2>&1; then
      ans=$(env -u REDISCLI_AUTH timeout 5 "$cli" -p "${port:-6379}" ping 2>&1 | head -n 1)
      case $ans in
        PONG) r=yes ;;
        *NOAUTH* | *'Authentication required'*) r=yes auth=required ;;
        *) r=no ;;
      esac
    fi
    v=$("$server" --version 2>/dev/null | grep -oE 'v=[0-9.]+' | head -n 1 | cut -d= -f2)
    sv_line db engine "$engine" version "$v" ready "$r" auth "$auth" ;;
esac
"#;

const RES: &str = r#"read -r l1 l5 l15 _ </proc/loadavg
mt=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo 2>/dev/null)
ma=$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo 2>/dev/null)
read -r dt df_ <<<"$(df -Pk / 2>/dev/null | awk 'NR == 2 {print $(NF - 4), $(NF - 2)}')"
sv_line res load1 "$l1" load5 "$l5" load15 "$l15" cpus "$(nproc 2>/dev/null)" \
  mem_total_kb "$mt" mem_avail_kb "$ma" disk_total_kb "$dt" disk_free_kb "$df_"
if [ -n "${SV_DETAIL_DIR:-}" ] && [ -d "$SV_DETAIL_DIR" ]; then
  sv_line res path "$SV_DETAIL_DIR" path_free_kb "$(df -Pk -- "$SV_DETAIL_DIR" 2>/dev/null | awk 'NR == 2 {print $(NF - 2)}')"
fi
"#;

/// The user-level probe of one node: helpers, its exports, then one
/// snippet per kind. A root-only kind has no snippet here.
pub(super) fn user_script(target: &DetailTarget, kinds: &[DetailKind]) -> String {
    let mut out = format!("{HELPERS}{}", target.exports());
    for kind in kinds {
        out.push_str(match kind {
            DetailKind::Service => SERVICE,
            DetailKind::Ports => PORTS,
            DetailKind::Container => CONTAINER,
            DetailKind::Db => DB,
            DetailKind::Res => RES,
            DetailKind::Fw | DetailKind::Journal => continue,
        });
    }
    out
}

/// The root-only probes, run on demand as `sudo ... bash -c <this>
/// sv-detail <unit> <kind>...` with one exec and a 20 s limit. Prints
/// `SV_ROOT_OK` first, so a refused sudo password (no output) is told apart
/// from a probe that found nothing. Reviewed text, not built from input.
pub const ROOT_DETAIL_SCRIPT: &str = concat!(
    r#"exec </dev/null
echo SV_ROOT_OK
unit=$1
shift
case $unit in '') ;; -* | *[!A-Za-z0-9:_.@-]*) echo "bad unit name" >&2; exit 2 ;; esac
"#,
    helpers!(),
    r#"for kind in "$@"; do
  case $kind in
    fw)
      if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q '^Status: active'; then
        ufw status numbered 2>/dev/null | head -n 30 | while IFS= read -r l; do
          [ -n "$l" ] && sv_line fw tool ufw active yes line "$l"
        done
      elif command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
        firewall-cmd --get-active-zones 2>/dev/null | grep -v '^[[:space:]]' | head -n 10 | while read -r z; do
          sv_line fw tool firewalld active yes zone "$z" \
            ports "$(firewall-cmd --zone="$z" --list-ports 2>/dev/null)" \
            services "$(firewall-cmd --zone="$z" --list-services 2>/dev/null)"
        done
      else
        sv_line fw tool none active no
      fi ;;
    journal)
      [ -n "$unit" ] || continue
      journalctl -u "$unit" -n 20 --no-pager -o short-iso 2>/dev/null | tail -n 20 | while IFS= read -r l; do
        sv_line journal line "$l"
      done ;;
    *) echo "bad detail kind" >&2; exit 2 ;;
  esac
done
"#
);
