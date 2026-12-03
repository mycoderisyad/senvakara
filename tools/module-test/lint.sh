#!/usr/bin/env bash
# Static checks of the bundled module catalog (fast, no containers):
#   - bash -n and shellcheck on every *.sh,
#   - the script contract of crates/workflow/modules/README.md where a grep
#     can decide it, for every script and its .apt.sh / .dnf.sh variants,
#   - script variants (ADR-035): a variant needs its base script, and a module
#     that lists a dnf-family system ships a .dnf.sh variant of every base
#     script that calls apt, dpkg or ufw,
#   - every host module has a test case in tools/module-test/cases/,
#   - with --base REF: a module whose files changed since REF bumped its
#     version in module.toml.
# Usage: tools/module-test/lint.sh [--base REF]
# The shellcheck binary comes from PATH, else (or with MODULE_LINT_DOCKER=1)
# from the pinned image below.
set -uo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd "$here/../.." && pwd)
modules=$repo/crates/workflow/modules
cases=$here/cases
SHELLCHECK_IMAGE=koalaman/shellcheck:v0.10.0
# Codes excluded everywhere (README "Lint"):
#   SC2154 - SV_* settings are exported by the preamble the app puts in front
#            of every script, so "referenced but not assigned" is always wrong.
#   SC1091 - `. /etc/os-release` exists on the host, not where lint runs.
#   SC2016 - modules write `$` text into config files (nginx) and hand
#            single-quoted programs to bash -c and awk on purpose.
EXCLUDE=SC2154,SC1091,SC2016
# Reviewed findings that are intended, as <path>:<code> (README "Lint").
ALLOW=(
  # A one-value loop that shares its check with object_storage's two-value one.
  crates/workflow/modules/app/monitoring/apply.sh:SC2066
  crates/workflow/modules/app/monitoring/check.sh:SC2066
  # /usr/share/keyrings already exists; -m only matters for the last folder.
  crates/workflow/modules/networking/cloudflared/apply.sh:SC2174
  # The list of SSH ports is split into words on purpose.
  crates/workflow/modules/networking/firewall/check.sh:SC2086
  # `test && test || { echo; exit; }` validation: the right side is the error path.
  crates/workflow/modules/networking/wireguard/apply.sh:SC2015
  # "^$file[[:space:]]" is a regular expression, not an array index.
  crates/workflow/modules/security/swap_file/apply.sh:SC1087
  crates/workflow/modules/security/swap_file/apply.dnf.sh:SC1087
  crates/workflow/modules/security/swap_file/check.sh:SC1087
)

base=
while [ $# -gt 0 ]; do
  case $1 in
    --base) base=$2; shift 2 ;;
    -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
done

problems=0
problem() { echo "FAIL $*"; problems=$((problems + 1)); }
toml() { tr -d '\r' <"$1" | sed -n "s/^$2 = \"\(.*\)\"/\1/p"; }
code() { tr -d '\r' <"$1" | grep -vE '^[[:space:]]*#'; } # without comment lines
said() { grep -vE '^[0-9]*:?[[:space:]]*(echo|printf)[[:space:]]'; } # drop message lines
# A Debian-only command as a word (crates/workflow/src/variant.rs DEBIAN_TOOLS).
debian_tools=$'(^|[[:space:];&|()`${}"\'])(apt|apt-get|apt-cache|apt-key|dpkg|dpkg-query|ufw)([[:space:];&|()`${}"\']|$)'
bases='key check prepare apply health remove rollback'

mapfile -t scripts < <(cd "$repo" && find crates/workflow/modules tools/module-test -name '*.sh' | sort)
echo "Checking ${#scripts[@]} scripts."

# 1. Syntax.
for f in "${scripts[@]}"; do
  bash -n "$repo/$f" 2>/dev/null || problem "$f: bash -n: $(bash -n "$repo/$f" 2>&1 | head -n 1)"
done

# 2. shellcheck. Module scripts have no shebang: the app runs them with
# `bash -euo pipefail` after the settings preamble.
if [ "${MODULE_LINT_DOCKER:-0}" != 1 ] && command -v shellcheck >/dev/null 2>&1; then
  sc=(shellcheck)
  prefix=
else
  docker image inspect "$SHELLCHECK_IMAGE" >/dev/null 2>&1 || docker pull -q "$SHELLCHECK_IMAGE" >/dev/null
  sc=(docker run --rm -v "$repo:/mnt:ro" -w /mnt "$SHELLCHECK_IMAGE")
  prefix=./
fi
shellchecked=0
while IFS= read -r line; do
  [ -n "$line" ] || continue
  file=${line%%:*}
  file=${file#./}
  code_id=$(grep -oE '\[SC[0-9]+\]$' <<<"$line" | tr -d '[]')
  case " ${ALLOW[*]} " in *" $file:$code_id "*) shellchecked=$((shellchecked + 1)); continue ;; esac
  problem "shellcheck $line"
done < <("${sc[@]}" --shell=bash --severity=style --exclude="$EXCLUDE" --format=gcc \
  "${scripts[@]/#/$prefix}" 2>&1)
echo "shellcheck: $shellchecked reviewed findings allowed."

# 3. Contract checks a grep can decide.
for dir in "$modules"/*/*/; do
  dir=${dir%/}
  [ -f "$dir/module.toml" ] || continue
  rel=${dir#"$repo"/}
  id=$(toml "$dir/module.toml" id)
  category=$(toml "$dir/module.toml" category)
  executor=$(toml "$dir/module.toml" executor)

  for f in "$dir"/*.sh; do
    [ -f "$f" ] || continue
    if code "$f" | grep -qE '(^|[;&|[:space:]])set[[:space:]]+(-[a-zA-Z]*x|-o[[:space:]]+xtrace)|bash[[:space:]]+-[a-zA-Z]*x'; then
      problem "${f#"$repo"/}: tracing (set -x) would print secrets"
    fi
  done

  # Script variants (ADR-035): <base>.sh, or <base>.apt.sh / <base>.dnf.sh next to it.
  for f in "$dir"/*.sh; do
    [ -f "$f" ] || continue
    name=$(basename "$f")
    if ! [[ $name =~ ^(key|check|prepare|apply|health|remove|rollback)(\.(apt|dnf))?\.sh$ ]]; then
      problem "$rel/$name: not a script a module may ship (<base>.sh, <base>.apt.sh or <base>.dnf.sh with base $bases)"
    elif [ -n "${BASH_REMATCH[2]}" ] && [ ! -f "$dir/${BASH_REMATCH[1]}.sh" ]; then
      problem "$rel/$name: a variant needs its base script ${BASH_REMATCH[1]}.sh next to it"
    elif [ "${BASH_REMATCH[1]}" = prepare ] && [ ! -f "$dir/rollback.sh" ]; then
      problem "$rel/$name: prepare scripts belong to guarded modules (with rollback.sh)"
    fi
  done
  # Guarded modules (ADR-031, amended 2026-12-04): [guard] names apply_secs.
  if [ -f "$dir/rollback.sh" ] && ! tr -d '\r' <"$dir/module.toml" | grep -qE '^apply_secs = [0-9]+$'; then
    problem "$rel/module.toml: a guarded module sets apply_secs in [guard]"
  fi
  if tr -d '\r' <"$dir/module.toml" | grep -E '^os = ' | grep -qE '"(fedora|rhel|rocky|almalinux|centos)>='; then
    for b in $bases; do
      if [ ! -f "$dir/$b.sh" ] || [ -f "$dir/$b.dnf.sh" ]; then
        continue
      fi
      if code "$dir/$b.sh" | said | grep -qE "$debian_tools"; then
        problem "$rel: lists a dnf-family system, but $b.sh calls apt, dpkg or ufw and there is no $b.dnf.sh"
      fi
    done
  fi

  for h in "$dir"/health.sh "$dir"/health.apt.sh "$dir"/health.dnf.sh; do
    [ -f "$h" ] || continue
    hn=$(basename "$h")
    code "$h" | said | grep -qwE 'sudo' && problem "$rel/$hn: uses sudo; health runs as the signed-in user"
    grep -q 'SV_HEALTH' "$h" || problem "$rel/$hn: never prints an SV_HEALTH line"
    # Every SV_HEALTH it prints names a state (or a variable holding one); absent and failed are stopped for a reason (ADR-038).
    bad=$(code "$h" | grep -oE 'SV_HEALTH[[:space:]]+[^[:space:]"]*' | grep -vE 'SV_HEALTH[[:space:]]+(running|degraded|stopped|unknown|absent|failed|\$)' || true)
    [ -z "$bad" ] || problem "$rel/$hn: SV_HEALTH with an unknown state: $(echo "$bad" | tr '\n' ' ')"
    last=$(code "$h" | grep -vE '^[[:space:]]*$' | tail -n 1)
    [[ $last =~ ^[[:space:]]*exit[[:space:]]+0[[:space:]]*$ ]] || problem "$rel/$hn: does not end with exit 0"
    if [ "$category" != monitoring ]; then
      # Only bash, coreutils and systemctl: curl, wget or docker as a command is out.
      code "$h" | said | grep -qE '(^|[;&|({]|\$\(|then|do|else)[[:space:]]*(curl|wget|docker)[[:space:]]' \
        && problem "$rel/$hn: runs curl, wget or docker (only bash, coreutils and systemctl)"
    fi
  done

  for c in "$dir"/check.sh "$dir"/check.apt.sh "$dir"/check.dnf.sh; do
    [ -f "$c" ] || continue
    cn=$(basename "$c")
    # Read-only: none of these may appear as a command.
    mut=$(code "$c" | said | grep -nE \
      '(apt-get|apt)[[:space:]]+(-[^[:space:]]+[[:space:]]+)*(install|remove|purge|upgrade|dist-upgrade|full-upgrade|update|autoremove)\b|systemctl[[:space:]]+(start|stop|restart|reload|enable|disable|mask|unmask|daemon-reload|try-reload-or-restart)\b|(^|[;&|[:space:]])(useradd|usermod|userdel|groupadd|chpasswd|chmod|chown|ln|mkdir|mv|cp|rm|tee|install|mkswap|fallocate)[[:space:]]|(swapon|swapoff)[[:space:]]+[^-[:space:]]|ufw[[:space:]]+(allow|deny|enable|disable|reset|delete|default)\b|sed[[:space:]]+-i|sysctl[[:space:]]+(-w|-p|--system)|timedatectl[[:space:]]+set-|docker[[:space:]]+(compose[[:space:]]+)?(up|down|pull|rm|run|start|stop|restart)\b' || true)
    [ -z "$mut" ] || problem "$rel/$cn: changes the system: $(echo "$mut" | head -n 3 | tr '\n' ' ')"
    # Writes go to /dev only (a temp file is still a write).
    w=$(code "$c" | grep -nE '[^0-9&<>]>{1,2}[[:space:]]*[^&[:space:]>)]' | grep -vE '>{1,2}[[:space:]]*/dev/(null|stderr|stdout)' || true)
    [ -z "$w" ] || problem "$rel/$cn: redirects output into a file: $(echo "$w" | head -n 2 | tr '\n' ' ')"
  done

  for r in "$dir"/remove.sh "$dir"/remove.apt.sh "$dir"/remove.dnf.sh; do
    [ -f "$r" ] || continue
    gone=$(code "$r" | said | grep -nE 'down[^#]*([[:space:]]-v\b|--volumes)|volume[[:space:]]+(rm|prune)\b|system[[:space:]]+prune\b|rm[[:space:]]+-[a-zA-Z]*r[a-zA-Z]*[[:space:]]+[^#]*/var/lib/' || true)
    [ -z "$gone" ] || problem "$rel/$(basename "$r"): may delete data (remove never does): $(echo "$gone" | head -n 2 | tr '\n' ' ')"
  done

  if [ "$executor" = ssh_script ]; then
    [ -f "$cases/${id%%.*}/${id#*.}.json" ] \
      || problem "module $id has no test case (add tools/module-test/cases/${id%%.*}/${id#*.}.json)"
  fi
done

# A case for a module that does not exist (renamed or removed).
for c in "$cases"/*/*.json; do
  [ -f "$c" ] || continue
  name=$(basename "$c" .json)
  cat=$(basename "$(dirname "$c")")
  [ -f "$modules/$cat/$name/module.toml" ] || problem "${c#"$repo"/}: no module $cat.$name"
done

# 4. Version bump for changed modules.
if [ -n "$base" ]; then
  (cd "$repo" && git rev-parse --verify -q "$base^{commit}" >/dev/null) \
    || problem "cannot compare with $base: git does not know it here"
  changed=$(cd "$repo" && git diff --name-only "$base"...HEAD -- crates/workflow/modules 2>/dev/null | awk -F/ 'NF >= 6 {print $4 "/" $5}' | sort -u)
  for m in $changed; do
    [ -f "$modules/$m/module.toml" ] || continue
    files=$(cd "$repo" && git diff --name-only "$base"...HEAD -- "crates/workflow/modules/$m" | grep -v "/module.toml$")
    [ -n "$files" ] || continue
    if ! (cd "$repo" && git diff "$base"...HEAD -- "crates/workflow/modules/$m/module.toml" | grep -qE '^\+version = '); then
      problem "$m: files changed since $base but module.toml kept its version"
    fi
  done
fi

if [ "$problems" -gt 0 ]; then
  echo "$problems problem(s)."
  exit 1
fi
echo "Lint passed."
