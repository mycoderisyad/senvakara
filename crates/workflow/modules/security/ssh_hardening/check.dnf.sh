# Read-only. Fedora / RHEL family: up to date when Senvakara's drop-in holds
# the wanted settings, sshd's effective configuration (sshd -T) agrees, and a
# new port is labelled for sshd in SELinux, open in firewalld (when it runs)
# and listening. sshd's privilege separation folder on these systems is
# packaged (/usr/share/empty.sshd), so /run/sshd is not looked for.
export LC_ALL=C
conf=/etc/ssh/sshd_config.d/00-senvakara-hardening.conf
port=${SV_PORT:-}

render() {
  echo "# Written by Senvakara (SSH hardening node). Change it there."
  [ -n "$port" ] && echo "Port $port"
  echo "PermitRootLogin $SV_PERMIT_ROOT_LOGIN"
  if [ "$SV_DISABLE_PASSWORDS" = 1 ]; then
    echo "PasswordAuthentication no"
    echo "KbdInteractiveAuthentication no"
  fi
  echo "PermitEmptyPasswords no"
}

if [ "$(cat "$conf" 2>/dev/null)" != "$(render)" ]; then
  echo "$conf does not hold these settings yet."
  exit 10
fi

effective=$(sshd -T) || { echo "sshd -T could not read the configuration." >&2; exit 2; }
value() { printf '%s\n' "$effective" | awk -v k="$1" '$1 == k { print $2; exit }'; }

want_root=$SV_PERMIT_ROOT_LOGIN
[ "$want_root" = prohibit-password ] && [ "$(value permitrootlogin)" = without-password ] && want_root=without-password
if [ "$(value permitrootlogin)" != "$want_root" ]; then
  echo "sshd still uses PermitRootLogin $(value permitrootlogin): another file sets it first."
  exit 10
fi
if [ "$SV_DISABLE_PASSWORDS" = 1 ]; then
  if [ "$(value passwordauthentication)" != no ] || [ "$(value kbdinteractiveauthentication)" != no ]; then
    echo "sshd still accepts passwords: another file sets it first."
    exit 10
  fi
fi
if [ -n "$port" ]; then
  if ! printf '%s\n' "$effective" | awk '$1 == "port" { print $2 }' | grep -qx "$port"; then
    echo "sshd is not configured for port $port."
    exit 10
  fi
  if command -v selinuxenabled >/dev/null 2>&1 && selinuxenabled && command -v semanage >/dev/null 2>&1; then
    labelled=$(semanage port -l | awk -v p="$port" '$1 == "ssh_port_t" && $2 == "tcp" { for (i = 3; i <= NF; i++) { v = $i; sub(/,$/, "", v); if (v == p) print "yes" } }')
    if [ -z "$labelled" ]; then
      echo "SELinux does not let sshd listen on tcp port $port yet."
      exit 10
    fi
  fi
  if [ "$port" != "$SV_SESSION_PORT" ] && systemctl is-active --quiet firewalld; then
    open=no
    for zone in $({ firewall-cmd --get-default-zone; firewall-cmd --get-active-zones | awk '/^[^[:space:]]/ { print $1 }'; } | sort -u); do
      if firewall-cmd --zone="$zone" --query-port="$port/tcp" >/dev/null 2>&1 \
        || [ "$(firewall-cmd --permanent --zone="$zone" --get-target 2>/dev/null || true)" = ACCEPT ]; then
        open=yes
      fi
    done
    if [ "$open" != yes ]; then
      echo "firewalld does not allow tcp port $port yet."
      exit 10
    fi
  fi
  if [ -z "$(ss -Hltn "sport = :$port")" ]; then
    echo "Nothing listens on port $port yet."
    exit 10
  fi
fi
echo "sshd uses these settings."
