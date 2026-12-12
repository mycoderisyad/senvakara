#!/usr/bin/env bash
# Module test harness (plan "Verifikasi"): every bundled host module, in a
# fresh systemd container per case and system, goes through
#   check (10) -> apply -> check (0) -> [rollback] -> apply again (no change)
#   -> health (as the unprivileged user) -> remove -> check/health again,
# plus, where a case asks for them, files uploaded with the module, further
# runs with other settings before the first check or after health, and paths
# remove must keep (examples/module_case/runs.rs),
# started the way the app starts it over SSH: password sudo on stdin, the
# secret block after it, the app's own launcher text, and the SV_HOST_* lines
# the app adds from the host's facts. See README.md.
#
# Usage: tools/module-test/run.sh [options]
#   --system S      debian:12, debian:13, ubuntu:22.04, ubuntu:24.04, rocky:9 or
#                   fedora:44 (repeat; default all). A module whose `os` list does
#                   not name the system is skipped, not failed.
#   --module ID     a module id such as database.redis (repeat; default all with a case)
#   --scripts-dir D use scripts emitted earlier by the module_case example
#                   instead of running cargo (for a host without cargo)
#   --out D         output folder (default target/module-test)
#   --keep          leave each container running after its case (for debugging)
#   --no-build      use existing images, do not docker build them
#
# SC2153: MODULE, SCRIPTS and the other upper-case names come from a case's
# meta.env. SC2016: single-quoted programs for `bash -c` expand on the host.
# shellcheck disable=SC2153,SC2016
set -uo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd "$here/../.." && pwd)
ALL_SYSTEMS=(debian:12 debian:13 ubuntu:22.04 ubuntu:24.04 rocky:9 fedora:44)
DOCKER=${DOCKER:-docker}
TEST_USER=svtest

# The Dockerfile and base image of a system (images/README in tools/module-test/README.md).
image_build_args() { # system -> "<dockerfile> <base image>"
  case $1 in
    rocky:9) echo "Dockerfile.rhel rockylinux:9" ;;
    fedora:*) echo "Dockerfile.rhel fedora:${1#fedora:}" ;;
    *) echo "Dockerfile $1" ;;
  esac
}

systems=()
modules=()
scripts_dir=
out=$repo/target/module-test
keep=0
build=1
while [ $# -gt 0 ]; do
  case $1 in
    --system) systems+=("$2"); shift 2 ;;
    --module) modules+=("$2"); shift 2 ;;
    --scripts-dir) scripts_dir=$2; shift 2 ;;
    --out) out=$2; shift 2 ;;
    --keep) keep=1; shift ;;
    --no-build) build=0; shift ;;
    -h|--help) sed -n '2,24p' "$0"; exit 0 ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
done
[ ${#systems[@]} -gt 0 ] || systems=("${ALL_SYSTEMS[@]}")
for s in "${systems[@]}"; do
  case " ${ALL_SYSTEMS[*]} " in *" $s "*) ;; *) echo "unknown system $s" >&2; exit 2 ;; esac
done

mkdir -p "$out/logs"
summary=$out/summary.tsv
: >"$summary"
started_all=$SECONDS

# --- Scripts as the app would upload them ----------------------------------
if [ -z "$scripts_dir" ]; then
  scripts_dir=$out/scripts
  echo "Emitting scripts with the module_case example (cargo)..."
  (cd "$repo" && cargo run -q -p senvakara-workflow --example module_case -- \
    emit-all tools/module-test/cases "$scripts_dir") || { echo "module_case failed" >&2; exit 1; }
fi
[ -f "$scripts_dir/app/launcher.sh" ] || { echo "$scripts_dir has no emitted scripts" >&2; exit 2; }
LAUNCHER=$(cat "$scripts_dir/app/launcher.sh")
LAUNCHER_SECRETS=$(cat "$scripts_dir/app/launcher-secrets.sh")
KILL_GROUP=$(cat "$scripts_dir/app/kill-group.sh")
GUARD_ARM=$(cat "$scripts_dir/app/guard-arm.sh")
GUARD_DISARM=$(cat "$scripts_dir/app/guard-disarm.sh")
mapfile -t SUDO <"$scripts_dir/app/sudo.argv"

failed=0
row() { # system module result detail seconds
  printf '%s\t%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" "$5" >>"$summary"
  printf '%-13s %-30s %-5s %s (%ss)\n' "$1" "$2" "$3" "$4" "$5"
  [ "$3" = fail ] && failed=1
  return 0
}

if [ -s "$scripts_dir/missing.txt" ]; then
  while read -r m; do
    [ -n "$m" ] && row all "$m" fail "module $m has no test case (add tools/module-test/cases/${m%%.*}/${m#*.}.json)" 0
  done <"$scripts_dir/missing.txt"
fi

if [ ${#modules[@]} -eq 0 ]; then
  for d in "$scripts_dir"/*/meta.env; do modules+=("$(basename "$(dirname "$d")")"); done
fi

# --- Helpers ---------------------------------------------------------------
# Uploads, further runs and their filled-in settings (examples/module_case/runs.rs).
# shellcheck source=tools/module-test/runs.sh
. "$here/runs.sh"
# Single-quoted word, as senvakara_workflow::shell_quote and the SSH adapter
# build the command line from argv.
sq() { local s=${1//\'/\'\\\'\'}; printf "'%s'" "$s"; }
argv_line() { local a out=; for a in "$@"; do out+="${out:+ }$(sq "$a")"; done; printf '%s' "$out"; }

CASE_T0=$SECONDS
log() { printf '[%4ss] %s\n' "$((SECONDS - CASE_T0))" "$*" >>"$LOG"; }

# Runs a command line as the signed-in user, as sshd would (`bash -c`).
as_user() { # stdin-file command-line
  "$DOCKER" exec -i -u "$TEST_USER" -w "/home/$TEST_USER" \
    -e HOME="/home/$TEST_USER" -e USER="$TEST_USER" -e LOGNAME="$TEST_USER" \
    "$CTR" bash -c "$2" <"$1"
}
as_root() { "$DOCKER" exec -i "$CTR" bash -c "$@"; }

# Upload: what SFTP upload_bytes does, a file with the given mode, owned by the user.
put_file() { # local remote mode
  "$DOCKER" exec -i -u "$TEST_USER" "$CTR" bash -c 'umask 077; cat >"$1" && chmod "$2" "$1"' sv-put "$2" "$3" <"$1"
}

secret_patterns() { # every secret value plus the sudo password, one per line
  [ -f "$CASE_DIR/secrets.values" ] && grep -v '^$' "$CASE_DIR/secrets.values"
  printf '%s\n' "$PW"
}

STEP_OUT=
STEP_CODE=
# Uploads and runs one script like wfrun/remote.rs run_script. Sets
# STEP_CODE (124 on timeout) and STEP_OUT (its stdout file).
run_script() { # label local-file [root:1|0]
  local label=$1 src=$2 root=${3:-$NEEDS_ROOT} stem path pidfile stdin argv=() pid t=0 ps_pid=
  SCRIPT_N=$((SCRIPT_N + 1))
  stem="$NODE_ID-$SCRIPT_N-$(basename "$src" .sh)"
  path="$RUN_DIR/$stem.sh"
  pidfile="$RUN_DIR/$stem.pgid"
  put_file "$(filled "$src")" "$path" 700 || { STEP_CODE=96; log "upload of $path failed"; return; }
  stdin=$WORK/stdin
  : >"$stdin"
  [ "$root" = 1 ] && { argv+=("${SUDO[@]}"); printf '%s\n' "$PW" >"$stdin"; }
  if [ "$HAS_SECRETS" = 1 ]; then
    argv+=(setsid -w bash -c "$LAUNCHER_SECRETS" sv-run "$pidfile" "$path" "$NONCE")
    cat "$CASE_DIR/secrets.stdin" >>"$stdin"
  else
    argv+=(setsid -w bash -c "$LAUNCHER" sv-run "$pidfile" "$path")
  fi
  STEP_OUT=$WORK/$stem.out
  log "--- [$label] $(basename "$src") as $([ "$root" = 1 ] && echo root || echo "$TEST_USER") ($path)"
  local t0=$SECONDS
  if [ "$HAS_SECRETS" = 1 ]; then
    (while :; do "$DOCKER" exec "$CTR" ps -eo args= 2>/dev/null; sleep 0.5; done) >>"$WORK/ps.txt" &
    ps_pid=$!
  fi
  as_user "$stdin" "$(argv_line "${argv[@]}")" >"$STEP_OUT" 2>"$WORK/$stem.err" &
  pid=$!
  while kill -0 "$pid" 2>/dev/null; do
    if [ "$t" -ge "$TIMEOUT" ]; then
      log "!!! $(basename "$src") took longer than $TIMEOUT s; ending its process group"
      local kstdin=$WORK/kill-stdin
      printf '%s\n' "$PW" >"$kstdin"
      as_user "$kstdin" "$(argv_line "${SUDO[@]}" bash -c "$KILL_GROUP" sv-kill "$pidfile")" >>"$LOG" 2>&1
      break
    fi
    sleep 1; t=$((t + 1))
  done
  wait "$pid"; STEP_CODE=$?
  [ "$t" -ge "$TIMEOUT" ] && STEP_CODE=124
  [ -n "$ps_pid" ] && { kill "$ps_pid" 2>/dev/null; wait "$ps_pid" 2>/dev/null; }
  sed 's/^/  | /' "$STEP_OUT" >>"$LOG"
  sed 's/^/  ! /' "$WORK/$stem.err" >>"$LOG"
  log "--- [$label] exit $STEP_CODE after $((SECONDS - t0)) s"
  if grep -qF -f <(secret_patterns) "$STEP_OUT" "$WORK/$stem.err" 2>/dev/null; then
    LEAK="$label printed a secret"
  fi
}

# One guard script as root (ARM / DISARM), like wfrun/guard.rs root_script.
guard_script() { # label script args...
  local label=$1 script=$2; shift 2
  local stdin=$WORK/guard-stdin
  printf '%s\n' "$PW" >"$stdin"
  log "--- [$label] guard script $*"
  as_user "$stdin" "$(argv_line "${SUDO[@]}" bash -c "$script" sv-guard "$@")" >>"$LOG" 2>&1
  STEP_CODE=$?
  log "--- [$label] exit $STEP_CODE"
}

# Like wfrun/remote/node.rs run_node: prepare.sh runs before the guard is armed
# (ADR-031, amended 2026-12-04). Sets STEP_CODE (0 when there is none).
prepare() { # run-number
  STEP_CODE=0
  has_script prepare || return 0
  run_script prepare "$SYS_DIR/run$1/prepare.sh"
}

# apply.sh with the guarded apply's own time limit (APPLY_TIMEOUT).
run_apply() { # label local-file
  local saved=$TIMEOUT
  TIMEOUT=${APPLY_TIMEOUT:-$TIMEOUT}
  run_script "$1" "$2"
  TIMEOUT=$saved
}

# Like wfrun/guard.rs arm: upload rollback.sh with the run's head, schedule it.
arm() { # run-number seconds
  local unit_var="GUARD_UNIT_$1" unit path
  unit=${!unit_var}
  SCRIPT_N=$((SCRIPT_N + 1))
  path="$RUN_DIR/$unit-rollback.sh"
  put_file "$SYS_DIR/run$1/rollback.sh" "$path" 700 || { STEP_CODE=96; return; }
  guard_script arm "$GUARD_ARM" "$unit" "$2" "$path"
}
disarm() { local unit_var="GUARD_UNIT_$1"; guard_script disarm "$GUARD_DISARM" "${!unit_var}"; }

# Health as wfrun/health.rs run_batch: `bash -s` as the user, no sudo, no secrets.
# Sets HEALTH to "<state> <detail>", mirroring senvakara_workflow::parse_batch,
# and HEALTH_LINES to the number of SV_HEALTH lines the probe printed.
HEALTH=
HEALTH_LINES=0
health() { # stdin-file wait-secs
  local raw=$WORK/health.out limit section
  limit=$(( (20 + $2 + 3) + 10 ))
  timeout -k 5 "$limit" "$DOCKER" exec -i -u "$TEST_USER" -w "/home/$TEST_USER" \
    -e HOME="/home/$TEST_USER" "$CTR" bash -c "$(argv_line bash -s)" <"$(filled "$1")" >"$raw" 2>>"$LOG"
  sed 's/^/  | /' "$raw" >>"$LOG"
  section=$(awk '/^SV_NODE /{cur=$2; next} /^SV_DONE$/{cur=""; next} cur=="0"{print}' "$raw")
  HEALTH_LINES=$(printf '%s\n' "$section" | grep -c '^[[:space:]]*SV_HEALTH ')
  local line
  line=$(printf '%s\n' "$section" | sed 's/^[[:space:]]*//' \
    | grep -E '^SV_HEALTH (running|degraded|stopped|unknown|absent|failed)( |$)' | tail -n 1)
  if [ -n "$line" ]; then
    HEALTH=${line#SV_HEALTH }
  else
    HEALTH="unknown health.sh gave no result: $(printf '%s\n' "$section" | grep -v '^[[:space:]]*$' | tail -n 1)"
  fi
  log "health: $HEALTH"
}

# `stopped` is what a module reports for "not running"; `absent` (not installed)
# and `failed` (systemd says failed) count as stopped everywhere stopped does
# (modules/README.md "Service and node actions"). Other words must match exactly.
health_is() { # expected
  case $1 in
    stopped) case ${HEALTH%% *} in stopped | absent | failed) return 0 ;; esac; return 1 ;;
    *) [ "${HEALTH%% *}" = "$1" ] ;;
  esac
}

# What a second apply must not change: package set, enabled units and the
# content of the configuration trees modules write to.
snapshot() {
  as_root '
    if command -v dpkg-query >/dev/null 2>&1; then
      dpkg-query -W -f "pkg \${Package} \${Version} \${Status}\n" 2>/dev/null
    else
      rpm -qa --qf "pkg %{NAME} %{VERSION}-%{RELEASE} %{ARCH}\n" 2>/dev/null
    fi
    systemctl list-unit-files --state=enabled --no-legend 2>/dev/null | awk "{print \"unit\", \$1}"
    { find /opt/senvakara -maxdepth 3 -type f -print0 2>/dev/null
      find /etc /usr/local/bin /usr/share/keyrings -xdev -type f \
        ! -path /etc/hostname ! -path /etc/hosts ! -path /etc/resolv.conf ! -path /etc/mtab \
        ! -path /etc/machine-id ! -path /etc/ld.so.cache ! -path "/etc/ssh/ssh_host_*" \
        -print0 2>/dev/null; } | sort -z | xargs -0 -r sha256sum 2>/dev/null
  ' | sort
}

skipping() { case " $SKIP_STEPS " in *" $1 "*) return 0 ;; esac; return 1; }
has_script() { case " $SCRIPTS " in *" $1 "*) return 0 ;; esac; return 1; }

FAIL=
fail() { [ -n "$FAIL" ] || FAIL="$1: $2"; log "FAIL $1: $2"; }

start_container() { # image
  "$DOCKER" rm -fv "$CTR" >/dev/null 2>&1
  # Privileged: systemd as PID 1 under cgroup v2 and Docker Engine inside the
  # container both need it. Anonymous volumes give the inner Docker a real
  # filesystem (overlay on overlay does not work); `rm -v` drops them.
  "$DOCKER" run -d --name "$CTR" --hostname sv-test --privileged --cgroupns=private \
    --tmpfs /run --tmpfs /run/lock -v /var/lib/docker -v /var/lib/containerd \
    "$1" >/dev/null || return 1
  local state
  for _ in $(seq 1 90); do
    state=$("$DOCKER" exec "$CTR" systemctl is-system-running 2>/dev/null)
    case $state in running|degraded) return 0 ;; esac
    sleep 1
  done
  log "systemd did not finish booting (state: $state)"
  return 1
}

stop_container() {
  [ "$keep" = 1 ] && { log "container $CTR kept"; return; }
  "$DOCKER" rm -fv "$CTR" >/dev/null 2>&1
}

# Applies a module named in `needs` with its own case (check, apply, check).
apply_need() { # module-id
  (
    CASE_DIR=$scripts_dir/$1
    # shellcheck source=/dev/null
    . "$CASE_DIR/meta.env"
    SCRIPT_N=$((SCRIPT_N + 100))
    log "=== need: $1"
    as_user /dev/null "$(argv_line mkdir -p -m 0700 "$RUN_DIR")"
    if [ -n "$MODULE_DIR" ]; then
      as_user /dev/null "$(argv_line mkdir -p -m 0700 "$MODULE_DIR")"
      for f in $EXTRA_FILES; do put_file "$CASE_DIR/files/$f" "$MODULE_DIR/$f" 600; done
      # The need's own uploads come from this case, which declares them too, so its
      # settings (@sha256:...) are filled in from the same files.
      for u in $UPLOADS; do
        if [ ! -f "$WORK/upload-${u%%=*}" ]; then
          log "need $1 uploads ${u%%=*}, which this case does not declare"; exit 1
        fi
        put_file "$WORK/upload-${u%%=*}" "$MODULE_DIR/${u%%=*}" 600
      done
    fi
    run_script "need $1 check" "$CASE_DIR/$SYS_SLUG/run1/check.sh"
    [ "$STEP_CODE" = 0 ] && exit 0
    if [ -f "$CASE_DIR/$SYS_SLUG/run1/prepare.sh" ]; then
      run_script "need $1 prepare" "$CASE_DIR/$SYS_SLUG/run1/prepare.sh"
      [ "$STEP_CODE" = 0 ] || exit 1
    fi
    run_script "need $1 apply" "$CASE_DIR/$SYS_SLUG/run1/apply.sh"
    [ "$STEP_CODE" = 0 ] || exit 1
    run_script "need $1 check" "$CASE_DIR/$SYS_SLUG/run1/check.sh"
    [ "$STEP_CODE" = 0 ]
  )
}

# --- One case on one system --------------------------------------------------
run_case() { # system module
  local system=$1 module=$2 image t0=$SECONDS
  CASE_T0=$SECONDS
  CASE_DIR=$scripts_dir/$module
  if [ ! -f "$CASE_DIR/meta.env" ]; then
    row "$system" "$module" fail "no case (or no such module)" 0; return
  fi
  # shellcheck source=/dev/null
  . "$CASE_DIR/meta.env"
  if [ -n "$SKIP" ]; then row "$system" "$module" skip "$SKIP" 0; return; fi
  case " $SKIP_ON " in *" $system "*) row "$system" "$module" skip "skip_on $system: $NOTES" 0; return ;; esac
  case " $SUPPORTED " in *" $system "*) ;; *) row "$system" "$module" skip "the module does not support $system" 0; return ;; esac

  SYS_SLUG=${system/:/-}
  SYS_DIR=$CASE_DIR/$SYS_SLUG
  LOG=$out/logs/$SYS_SLUG/$module.log
  mkdir -p "$(dirname "$LOG")"
  : >"$LOG"
  WORK=$(mktemp -d)
  if ! prepare_uploads; then
    rm -rf "$WORK"
    row "$system" "$module" skip "${SKIP_WHY:-an upload could not be read}" 0
    return
  fi
  CTR=svmt-${system/[:.]/-}-${module//[._]/-}
  CTR=${CTR//./-}
  image=senvakara-module-test:${system/:/-}
  FAIL='' LEAK='' SCRIPT_N=0
  PW=$(head -c 18 /dev/urandom | base64 | tr -d '/+=')
  log "=== $module on $system ($CASE_FILE, version $VERSION)"
  log "notes: $NOTES"
  [ -n "$SKIP_STEPS" ] && log "skip_steps: $SKIP_STEPS"

  if ! start_container "$image"; then
    fail boot "the container did not start"
  else
    # The signed-in user: password sudo, like an account made by a cloud image.
    # Debian and Ubuntu give sudo to the group sudo, the RHEL family to wheel.
    as_root "g=sudo; getent group sudo >/dev/null || g=wheel; useradd -m -s /bin/bash -G \$g $TEST_USER && chpasswd" <<<"$TEST_USER:$PW" >>"$LOG" 2>&1 \
      || fail setup "could not create $TEST_USER"
    local os
    # VERSION_ID of the RHEL family carries a minor (9.5); a system is named by its major.
    os=$(as_root '. /etc/os-release; v=$VERSION_ID; case $ID in rocky|almalinux|rhel|centos) v=${v%%.*} ;; esac; echo "$ID:$v"')
    [ "$os" = "$system" ] || fail setup "the container runs $os, not $system"
    # systemd makes / a shared mount on a real host (container mounts such as
    # node exporter's `rslave` need it); in a container it stays private, so
    # do what the docker:dind entrypoint does.
    as_root 'mount --make-rshared /' >>"$LOG" 2>&1 || fail setup "could not make / a shared mount"
    # The app reaches the host over SSH, so sshd is running; with socket
    # activation (Ubuntu 22.10+) it starts only on a first connection.
    as_root 'timeout 5 bash -c "exec 3<>/dev/tcp/127.0.0.1/22 && head -c 4 <&3" >/dev/null' \
      || fail setup "sshd does not answer on port 22"
    as_user /dev/null "$(argv_line mkdir -p -m 0700 "$RUN_DIR")" >>"$LOG" 2>&1 || fail setup "no run folder"
    if [ -n "$MODULE_DIR" ] && [ -z "$FAIL" ]; then
      as_user /dev/null "$(argv_line mkdir -p -m 0700 "$MODULE_DIR")"
      for f in $EXTRA_FILES; do put_file "$CASE_DIR/files/$f" "$MODULE_DIR/$f" 600 || fail setup "upload $f"; done
      for u in $UPLOADS; do
        put_file "$WORK/upload-${u%%=*}" "$MODULE_DIR/${u%%=*}" 600 || fail setup "upload ${u%%=*}"
      done
    fi
    for need in $NEEDS; do
      [ -z "$FAIL" ] || break
      apply_need "$need" || fail needs "$need did not apply"
    done
    [ -z "$FAIL" ] && steps
  fi

  # Secrets: never in an uploaded file, never in a command line.
  if [ "$HAS_SECRETS" = 1 ] && [ -n "$CTR" ]; then
    if as_root "grep -rlF -f /dev/stdin $(sq "$RUN_DIR")" < <(secret_patterns) >>"$LOG" 2>&1; then
      LEAK=${LEAK:-a secret is in an uploaded file}
    fi
    if [ -f "$WORK/ps.txt" ] && grep -qF -f <(secret_patterns) "$WORK/ps.txt"; then
      if skipping ps_secrets; then
        log "secrets: in ps, accepted by skip_steps ps_secrets (see the case notes)"
      else
        LEAK=${LEAK:-a secret showed up in ps}
      fi
      # Which command lines, with the values masked.
      grep -F -f <(secret_patterns) "$WORK/ps.txt" | sort -u | head -n 10 | while IFS= read -r line; do
        while IFS= read -r s; do [ -n "$s" ] && line=${line//"$s"/***}; done < <(secret_patterns)
        log "  in ps: $line"
      done
    fi
    log "secrets: checked the run folder, every step's output and $(grep -c '^ps -eo' "$WORK/ps.txt" 2>/dev/null || echo 0) ps samples"
  fi
  [ -n "$LEAK" ] && fail secrets "$LEAK"
  stop_container
  rm -rf "$WORK"

  local took=$((SECONDS - t0)) note=
  [ -n "$SKIP_STEPS" ] && note=" (not run: $SKIP_STEPS)"
  if [ -n "$FAIL" ]; then
    row "$system" "$module" fail "$FAIL" "$took"
  else
    row "$system" "$module" pass "ok$note" "$took"
  fi
}

# The step sequence for one module; on the first failure the rest is skipped.
steps() {
  if [ "$MONITOR" = 1 ]; then
    # wfrun/health.rs monitor_step: one probe, no wait.
    health "$SYS_DIR/health-0.stdin" 0
    [ "$HEALTH_LINES" = 1 ] || fail health "health.sh printed $HEALTH_LINES SV_HEALTH lines, not one"
    health_is "$EXPECT_HEALTH" || fail health "expected $EXPECT_HEALTH, got: $HEALTH"
    return
  fi

  if has_script key; then
    run_script key "$SYS_DIR/run1/key.sh"
    [ "$STEP_CODE" = 0 ] || { fail key "key.sh exited $STEP_CODE"; return; }
    [ "$(grep -c '^SV_DEPLOY_KEY ssh-ed25519 ' "$STEP_OUT")" = 1 ] \
      || { fail key "key.sh did not print exactly one SV_DEPLOY_KEY line"; return; }
  fi

  extra_runs before || return

  if has_script check && ! skipping check; then
    run_script check "$SYS_DIR/run1/check.sh"
    [ "$STEP_CODE" = "$EXPECT_CHECK" ] || { fail check "first check exited $STEP_CODE, expected $EXPECT_CHECK"; return; }
  fi
  skipping apply && return

  # Run 1: apply (guarded: prepare.sh, then armed, as wfrun/remote/node.rs run_node).
  prepare 1; [ "$STEP_CODE" = 0 ] || { fail apply "prepare.sh exited $STEP_CODE"; return; }
  if [ "$GUARDED" = 1 ]; then
    arm 1 900; [ "$STEP_CODE" = 0 ] || { fail apply "the rollback could not be armed"; return; }
  fi
  run_apply apply "$SYS_DIR/run1/apply.sh"
  [ "$STEP_CODE" = 0 ] || { fail apply "apply.sh exited $STEP_CODE"; return; }
  if has_script check && ! skipping recheck; then
    run_script recheck "$SYS_DIR/run1/check.sh"
    [ "$STEP_CODE" = 0 ] || { fail recheck "check after apply exited $STEP_CODE"; return; }
  fi

  local run=2
  if [ "$GUARDED" = 1 ]; then
    if skipping rollback; then
      disarm 1; [ "$STEP_CODE" = 0 ] || { fail apply "disarm exited $STEP_CODE"; return; }
    else
      # The sign-in proof never comes: let the armed timer's service run now.
      log "--- [rollback] starting $GUARD_UNIT_1.service as its timer would"
      as_root "systemctl start $GUARD_UNIT_1.service" >>"$LOG" 2>&1
      # The transient service runs in the background; give it two minutes.
      as_root "for _ in \$(seq 1 120); do
          test -e /var/lib/senvakara/guard/$GUARD_UNIT_1.ran && test ! -e /var/lib/senvakara/guard/$GUARD_UNIT_1 && exit 0
          sleep 1
        done; exit 1" \
        || { fail rollback "run.sh did not leave the .ran marker and remove the backup within 120 s"; return; }
      as_root "journalctl -u $GUARD_UNIT_1.service --no-pager -q" 2>&1 | sed 's/^/  r /' >>"$LOG"
      run_script rollback-check "$SYS_DIR/run1/check.sh"
      [ "$STEP_CODE" = 10 ] || { fail rollback "check after the rollback exited $STEP_CODE, expected 10"; return; }
      prepare 2; [ "$STEP_CODE" = 0 ] || { fail rollback "prepare.sh exited $STEP_CODE"; return; }
      arm 2 900; [ "$STEP_CODE" = 0 ] || { fail rollback "could not arm again"; return; }
      run_apply apply "$SYS_DIR/run2/apply.sh"
      [ "$STEP_CODE" = 0 ] || { fail rollback "apply after the rollback exited $STEP_CODE"; return; }
      run_script recheck "$SYS_DIR/run2/check.sh"
      [ "$STEP_CODE" = 0 ] || { fail rollback "check after the second apply exited $STEP_CODE"; return; }
      disarm 2; [ "$STEP_CODE" = 0 ] || { fail rollback "disarm exited $STEP_CODE"; return; }
      run=3
    fi
  fi

  if ! skipping reapply; then
    local before=$WORK/before.txt after=$WORK/after.txt
    skipping idempotence || snapshot >"$before"
    prepare "$run"; [ "$STEP_CODE" = 0 ] || { fail reapply "prepare.sh exited $STEP_CODE"; return; }
    [ "$GUARDED" = 1 ] && { arm "$run" 900; [ "$STEP_CODE" = 0 ] || { fail reapply "could not arm"; return; }; }
    run_apply reapply "$SYS_DIR/run$run/apply.sh"
    [ "$STEP_CODE" = 0 ] || { fail reapply "second apply.sh exited $STEP_CODE"; return; }
    if has_script check; then
      run_script reapply-check "$SYS_DIR/run$run/check.sh"
      [ "$STEP_CODE" = 0 ] || { fail reapply "check after the second apply exited $STEP_CODE"; return; }
    fi
    [ "$GUARDED" = 1 ] && { disarm "$run"; [ "$STEP_CODE" = 0 ] || { fail reapply "disarm exited $STEP_CODE"; return; }; }
    if ! skipping idempotence; then
      snapshot >"$after"
      if ! diff "$before" "$after" >"$WORK/diff.txt"; then
        log "--- [idempotence] the second apply changed:"
        sed 's/^/  ~ /' "$WORK/diff.txt" | head -n 60 >>"$LOG"
        fail idempotence "the second apply changed $(grep -c '^[<>]' "$WORK/diff.txt") package/unit/file entries"
        return
      fi
    fi
  fi

  if has_script health && ! skipping health; then
    health "$SYS_DIR/health-after.stdin" 90
    [ "$HEALTH_LINES" = 1 ] || { fail health "health.sh printed $HEALTH_LINES SV_HEALTH lines, not one"; return; }
    health_is "$EXPECT_HEALTH" || { fail health "expected $EXPECT_HEALTH, got: $HEALTH"; return; }
  fi

  extra_runs after_health || return

  if has_script remove && ! skipping remove; then
    run_script remove "$SYS_DIR/remove.sh"
    [ "$STEP_CODE" = 0 ] || { fail remove "remove.sh exited $STEP_CODE"; return; }
    local keep
    for keep in $REMOVE_KEEPS; do
      as_root "test -e $(sq "$keep")" || { fail remove "remove.sh deleted $keep"; return; }
      grep -qF "$keep" "$STEP_OUT" || { fail remove "remove.sh did not say it left $keep"; return; }
    done
    if ! skipping after_remove; then
      if has_script check; then
        run_script after-remove-check "$SYS_DIR/run1/check.sh"
        [ "$STEP_CODE" = 10 ] || { fail after_remove "check after remove exited $STEP_CODE, expected 10"; return; }
      fi
      if has_script health; then
        health "$SYS_DIR/health-0.stdin" 0
        # README: "stopped = not running, failed, or not installed"; a removed
        # service is `absent` when the module has a [service], else `stopped`.
        health_is stopped || { fail after_remove "health after remove is not stopped or absent: $HEALTH"; return; }
      fi
    fi
  fi
}

# --- Main --------------------------------------------------------------------
for system in "${systems[@]}"; do
  image=senvakara-module-test:${system/:/-}
  if [ "$build" = 1 ]; then
    echo "Building $image..."
    read -r dockerfile base <<<"$(image_build_args "$system")"
    "$DOCKER" build -q -f "$here/images/$dockerfile" --build-arg "BASE=$base" -t "$image" "$here/images" >/dev/null \
      || { row "$system" image fail "docker build failed" 0; continue; }
  fi
  for module in "${modules[@]}"; do
    run_case "$system" "$module"
  done
done

total=$((SECONDS - started_all))
{
  echo "| system | module | result | detail | seconds |"
  echo "|---|---|---|---|---|"
  awk -F'\t' '{printf "| %s | %s | %s | %s | %s |\n", $1, $2, $3, $4, $5}' "$summary"
  echo
  echo "Total: $total s; $(grep -c "	pass	" "$summary") pass, $(grep -c "	fail	" "$summary") fail, $(grep -c "	skip	" "$summary") skipped."
} >"$out/summary.md"
echo
tail -n 1 "$out/summary.md"
echo "Logs: $out/logs, table: $out/summary.md"
exit "$failed"
