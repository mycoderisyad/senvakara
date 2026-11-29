# Install valkey-server from the distribution (Debian 12: the official bookworm-backports
# repository), write the settings to a valkey-owned 0600 file that includes the packaged
# valkey.conf, point the service at it with a drop-in and restart it when they change.
# Refuses a port that Redis uses. Never prints the password.
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
pass="${SV_PASSWORD:-}"
lock=(-o DPkg::Lock::Timeout=300)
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

apt-get -q "${lock[@]}" update
apt-get -y -q "${lock[@]}" install ca-certificates

target=()
if [ "$ID" = debian ] && [ "$VERSION_CODENAME" = bookworm ]; then
  # Debian 12 has Valkey only in the official backports; skip the file when the host
  # already lists bookworm-backports elsewhere (cloud images often do).
  others=$(grep -rlsE 'bookworm-backports' /etc/apt/sources.list /etc/apt/sources.list.d/ | grep -vx "$bp" || true)
  if [ -z "$others" ]; then
    tmp=$(mktemp)
    render_bp >"$tmp"
    if [ "$(cat "$bp" 2>/dev/null)" != "$(cat "$tmp")" ]; then
      install -m 0644 "$tmp" "$bp"
    fi
    rm -f "$tmp"
    apt-get -q "${lock[@]}" update
  fi
  target=(-t bookworm-backports)
fi

if [ -z "$(apt-cache policy valkey-server 2>/dev/null | awk '$1 == "Candidate:" && $2 != "(none)" { print $2 }')" ]; then
  echo "The apt sources of this host offer no valkey-server package (on Ubuntu it is in universe)."; exit 2
fi
apt-get -y -q "${lock[@]}" install "${target[@]}" valkey-server

changed=0
tmp=$(umask 077; mktemp)
render_conf >"$tmp"
if ! cmp -s "$tmp" "$conf" || [ "$(stat -c '%a %U' "$conf" 2>/dev/null)" != "600 valkey" ]; then
  install -m 0600 -o valkey -g valkey "$tmp" "$conf"
  changed=1
fi
rm -f "$tmp"

tmp=$(mktemp)
render_dropin >"$tmp"
if ! cmp -s "$tmp" "$dropin"; then
  install -d -m 0755 "$(dirname "$dropin")"
  install -m 0644 "$tmp" "$dropin"
  systemctl daemon-reload
  changed=1
fi
rm -f "$tmp"

systemctl enable valkey-server
if [ "$changed" = 1 ] || ! systemctl is-active --quiet valkey-server; then
  systemctl restart valkey-server
fi
echo "Valkey $(dpkg-query -W -f='${Version}' valkey-server) is installed and listens on $SV_BIND port $SV_PORT."
