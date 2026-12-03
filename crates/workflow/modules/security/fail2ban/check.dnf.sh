# Read-only. Fedora / Rocky / AlmaLinux: up to date when fail2ban runs with
# Senvakara's sshd jail as set here (its ban action follows whether
# firewalld runs, see apply.dnf.sh) and the jail is loaded.
export LC_ALL=C
jail=/etc/fail2ban/jail.d/senvakara-sshd.local

if ! rpm -q fail2ban-server python3-systemd >/dev/null 2>&1; then
  echo "fail2ban-server or python3-systemd is not installed."
  exit 10
fi

if systemctl is-active --quiet firewalld; then
  banaction=firewallcmd-rich-rules
else
  banaction=nftables-multiport
fi
ports=$( { echo "$SV_SESSION_PORT"; { sshd -T 2>/dev/null || true; } | awk '$1 == "port" { print $2 }'; } | sort -un | paste -sd, -)
render() {
  echo "# Written by Senvakara (fail2ban node). Change it there."
  echo "[sshd]"
  echo "enabled = true"
  echo "backend = systemd"
  echo "banaction = $banaction"
  echo "port = $ports"
  echo "maxretry = $SV_MAX_RETRY"
  echo "findtime = ${SV_FIND_MINUTES}m"
  echo "bantime = ${SV_BAN_MINUTES}m"
}
if [ "$(cat "$jail" 2>/dev/null)" != "$(render)" ]; then
  echo "$jail does not hold these settings yet."
  exit 10
fi
if ! systemctl is-active --quiet fail2ban; then
  echo "fail2ban is not running."
  exit 10
fi
if ! fail2ban-client status sshd >/dev/null 2>&1; then
  echo "fail2ban runs, but the sshd jail is not loaded."
  exit 10
fi
echo "fail2ban watches SSH sign-ins on port(s) $ports and bans with $banaction."
