# Read-only. Up to date when valkey-server is installed from the distribution's packages,
# the Senvakara settings file and service drop-in hold these settings and valkey-server
# runs. Refuses a port that Redis uses. Never prints the password.
export LC_ALL=C
pass="${SV_PASSWORD:-}"
. /etc/os-release
conf=/etc/valkey/senvakara.conf
dropin=/etc/systemd/system/valkey-server.service.d/senvakara.conf
bp=/etc/apt/sources.list.d/debian-backports.sources

case "$ID" in
  debian|ubuntu) ;;
  *) echo "Valkey is only set up for Debian and Ubuntu, this host is $ID."; exit 2 ;;
esac
# The Ubuntu 22.04 archive has no Valkey package (checked on packages.ubuntu.com).
if [ "$ID" = ubuntu ] && [ "$VERSION_CODENAME" = jammy ]; then
  echo "Ubuntu 22.04 has no Valkey package; use Ubuntu 24.04 or Debian 12 or newer."; exit 2
fi
if [ -n "$pass" ]; then
  case "$pass" in
    *[!!-~]* | *\"* | *\'* | *\\*)
      echo "The password must be visible ASCII characters without spaces, quotes or backslashes."; exit 2 ;;
  esac
  if [ "${#pass}" -lt 8 ] || [ "${#pass}" -gt 128 ]; then
    echo "The password must be 8 to 128 characters long."; exit 2
  fi
elif [ "$SV_BIND" = 0.0.0.0 ]; then
  echo "Valkey needs a password when it listens on 0.0.0.0."; exit 2
fi

# Redis on the same port: refuse instead of fighting over it.
if dpkg-query -W -f='${Status}' redis-server 2>/dev/null | grep -q 'install ok installed'; then
  rport=$(awk '$1 == "port" { p = $2 } END { print p }' /etc/redis/redis.conf 2>/dev/null || true)
  if [ "${rport:-6379}" = "$SV_PORT" ]; then
    echo "Redis is installed on this host and uses port $SV_PORT; choose another port for Valkey."; exit 2
  fi
fi
if command -v ss >/dev/null 2>&1; then
  # Without the right to see process names (some containers) ss lists none; the package
  # check above still catches Redis then.
  owner=$(ss -Htlnp "sport = :$SV_PORT" 2>/dev/null || true)
  if grep -q '"redis-server"' <<<"$owner"; then
    echo "Port $SV_PORT is already used by redis-server; choose another port for Valkey."; exit 2
  fi
  if grep -q 'users:' <<<"$owner" && ! grep -q '"valkey-server"' <<<"$owner"; then
    echo "Port $SV_PORT is already used by another program; choose another port for Valkey."; exit 2
  fi
fi

render_bp() {
  echo "Types: deb"
  echo "URIs: https://deb.debian.org/debian"
  echo "Suites: bookworm-backports"
  echo "Components: main"
  echo "Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg"
}
render_conf() {
  echo "# Written by Senvakara (Valkey node). Change it there."
  echo "include /etc/valkey/valkey.conf"
  if [ "$SV_BIND" = 0.0.0.0 ]; then echo "bind 0.0.0.0"; else echo "bind 127.0.0.1 -::1"; fi
  echo "port $SV_PORT"
  if [ "$SV_MAXMEMORY_MB" -gt 0 ]; then echo "maxmemory ${SV_MAXMEMORY_MB}mb"; else echo "maxmemory 0"; fi
  if [ -n "$pass" ]; then echo "requirepass $pass"; fi
}
render_dropin() {
  echo "# Written by Senvakara (Valkey node). Change it there."
  echo "[Service]"
  echo "ExecStart="
  echo "ExecStart=/usr/bin/valkey-server $conf --supervised systemd --daemonize no"
}

if [ "$ID" = debian ] && [ "$VERSION_CODENAME" = bookworm ]; then
  others=$(grep -rlsE 'bookworm-backports' /etc/apt/sources.list /etc/apt/sources.list.d/ | grep -vx "$bp" || true)
  if [ -z "$others" ] && [ "$(cat "$bp" 2>/dev/null)" != "$(render_bp)" ]; then
    echo "The Debian bookworm-backports repository is not set up."; exit 10
  fi
fi
if ! dpkg-query -W -f='${Status}' valkey-server 2>/dev/null | grep -q 'install ok installed'; then
  echo "The valkey-server package is not installed."; exit 10
fi
if [ "$(cat "$conf" 2>/dev/null)" != "$(render_conf)" ] || [ "$(stat -c '%a %U' "$conf" 2>/dev/null)" != "600 valkey" ]; then
  echo "$conf does not hold these settings yet."; exit 10
fi
if [ "$(cat "$dropin" 2>/dev/null)" != "$(render_dropin)" ]; then
  echo "The valkey-server service does not read the Senvakara settings yet."; exit 10
fi
if ! systemctl is-enabled --quiet valkey-server || ! systemctl is-active --quiet valkey-server; then
  echo "valkey-server is not enabled and running."; exit 10
fi
# An output for later nodes (WF-PROD-34).
echo "SV_OUT port $SV_PORT"
echo "Valkey runs on port $SV_PORT with these settings."
