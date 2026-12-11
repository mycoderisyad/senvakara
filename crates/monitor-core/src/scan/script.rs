//! The scan as one fixed shell script (MON-IMPL-12).
//!
//! Run as `sh -c <SCAN_SCRIPT>` in one SSH exec, as the signed-in user,
//! never with sudo. It only reads: `/proc`, the cgroup tree, `systemctl
//! list-units` and `show`, `docker ps`, `ss`, and the `server_name` lines
//! of nginx and the site lines of a Caddyfile (no other line of a web
//! server's configuration leaves the host). No caller input is part of it.
//! Every section starts with a `@@NAME` line, every list is capped with
//! `head`, and stdin is closed first: a program that reads stdin (the
//! Docker CLI does) must not eat the script when a shell reads it from
//! there.

/// The section names, in order; `END` is printed last, so a cut output
/// is told from a whole one.
pub(super) const SECTIONS: [&str; 12] = [
    "SCAN",
    "UID",
    "MOUNTS",
    "CGROUPS",
    "UNITS",
    "UNITFILES",
    "DOCKER",
    "LISTEN",
    "PIDS",
    "NGINX",
    "CADDY",
    "END",
];

/// The scan script. Fixed text.
pub const SCAN_SCRIPT: &str = r#"exec </dev/null
echo '@@SCAN 1'
echo "@@UID $(id -u)"
echo '@@MOUNTS'
grep -E '^[^ ]+ [^ ]+ cgroup2? ' /proc/self/mounts 2>/dev/null | head -n 100
echo '@@CGROUPS'
for d in /sys/fs/cgroup/system.slice/*/ /sys/fs/cgroup/docker/*/; do [ -d "$d" ] && echo "$d"; done | head -n 1000
echo '@@UNITS'
if command -v systemctl >/dev/null 2>&1; then
  systemctl list-units --type=service --state=running --no-legend --plain --no-pager 2>&1 | head -n 500
  echo '@@UNITFILES'
  systemctl list-units --type=service --state=running --no-legend --plain --no-pager 2>/dev/null | awk '{print $1}' | head -n 500 | xargs -r systemctl show --no-pager -p Id -p FragmentPath -- 2>/dev/null
else
  echo '@@ABSENT'
fi
echo '@@DOCKER'
if command -v docker >/dev/null 2>&1; then
  out=$(docker ps --no-trunc --format '{{.ID}}|{{.Names}}|{{.Image}}|{{.State}}|{{.Label "com.docker.compose.project"}}|{{.Label "com.docker.compose.service"}}' 2>&1)
  code=$?
  printf '%s\n' "$out" | head -n 500
  echo "@@EXIT $code"
else
  echo '@@ABSENT'
fi
echo '@@LISTEN'
if command -v ss >/dev/null 2>&1; then
  ss -H -tulnp 2>&1 | head -n 500
  echo '@@PIDS'
  for p in $(ss -H -tulnp 2>/dev/null | grep -o 'pid=[0-9]*' | cut -d= -f2 | sort -un | head -n 200); do
    printf '%s %s\n' "$p" "$(grep -m 1 -E '^(0::|[0-9]+:name=systemd:)' /proc/$p/cgroup 2>/dev/null)"
  done
else
  echo '@@ABSENT'
fi
echo '@@NGINX'
if [ -d /etc/nginx ]; then
  for d in /etc/nginx/sites-enabled /etc/nginx/conf.d; do
    if [ -d "$d" ] && ! { [ -r "$d" ] && [ -x "$d" ]; }; then echo "@@UNREADABLE $d"; fi
  done
  for f in /etc/nginx/nginx.conf /etc/nginx/sites-enabled/* /etc/nginx/conf.d/*.conf; do
    [ -f "$f" ] || continue
    echo "@@FILE $f"
    if [ -r "$f" ]; then
      grep -E '^[[:space:]]*server_name[[:space:]]' "$f" 2>/dev/null | head -n 100
    else
      echo "@@UNREADABLE $f"
    fi
  done
else
  echo '@@ABSENT'
fi
echo '@@CADDY'
if [ -e /etc/caddy/Caddyfile ]; then
  if [ -r /etc/caddy/Caddyfile ]; then
    grep -E '^[^[:space:]#(@][^{]*[{][[:space:]]*$' /etc/caddy/Caddyfile 2>/dev/null | head -n 100
  else
    echo '@@UNREADABLE /etc/caddy/Caddyfile'
  fi
else
  echo '@@ABSENT'
fi
echo '@@END'
"#;
