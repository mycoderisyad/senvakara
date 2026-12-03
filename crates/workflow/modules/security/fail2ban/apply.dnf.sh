# Fedora / Rocky / AlmaLinux: install fail2ban, write the sshd jail, restart.
# Fedora ships fail2ban itself; on Rocky and AlmaLinux it comes from EPEL,
# which this script turns on as a visible step (EPEL "Getting started":
# enable the distribution's CRB repository, then install epel-release;
# https://docs.fedoraproject.org/en-US/epel/getting-started/). The
# epel-release package is taken from the distribution's own signed
# repository rather than from the download link.
# Packaging (https://src.fedoraproject.org/rpms/fail2ban): fail2ban-server
# brings python3-systemd (journal backend) and nftables, and its SELinux
# policy where SELinux is used. The meta package is not installed: it also
# pulls a mail server and firewalld. The jail names its ban action itself:
# firewallcmd-rich-rules when firewalld runs (what the fail2ban-firewalld
# package sets), nftables-multiport otherwise, so installing fail2ban never
# installs or enables firewalld behind the user's back.
export LC_ALL=C
os_id=${SV_HOST_OS_ID:-$(. /etc/os-release && echo "$ID")}

case $os_id in
  fedora) ;;
  rocky | almalinux)
    if ! rpm -q epel-release >/dev/null 2>&1; then
      if ! dnf config-manager --help >/dev/null 2>&1; then
        dnf -y -q install dnf-plugins-core
      fi
      if [ -z "$(dnf -q repolist --enabled | awk '$1 == "crb"')" ]; then
        dnf config-manager --set-enabled crb
        echo "Turned on the CRB repository (EPEL packages may need it)."
      fi
      dnf -y -q install epel-release
      echo "Turned on the EPEL repository (package epel-release)."
    fi
    ;;
  *)
    echo "This script installs fail2ban on Fedora, Rocky Linux and AlmaLinux; this host runs ${os_id:-an unknown system}." >&2
    exit 3
    ;;
esac
dnf -y -q install fail2ban-server python3-systemd

if systemctl is-active --quiet firewalld; then
  banaction=firewallcmd-rich-rules
else
  banaction=nftables-multiport
fi
jail=/etc/fail2ban/jail.d/senvakara-sshd.local
ports=$( { echo "$SV_SESSION_PORT"; { sshd -T 2>/dev/null || true; } | awk '$1 == "port" { print $2 }'; } | sort -un | paste -sd, -)
tmp=$(mktemp)
{
  echo "# Written by Senvakara (fail2ban node). Change it there."
  echo "[sshd]"
  echo "enabled = true"
  echo "backend = systemd"
  echo "banaction = $banaction"
  echo "port = $ports"
  echo "maxretry = $SV_MAX_RETRY"
  echo "findtime = ${SV_FIND_MINUTES}m"
  echo "bantime = ${SV_BAN_MINUTES}m"
} >"$tmp"
install -m 0644 "$tmp" "$jail"
rm -f "$tmp"
if command -v selinuxenabled >/dev/null 2>&1 && selinuxenabled; then
  restorecon "$jail"
fi

systemctl enable fail2ban
systemctl restart fail2ban
# The server needs a moment before it answers.
for _ in $(seq 1 20); do
  fail2ban-client ping >/dev/null 2>&1 && break
  sleep 0.5
done
fail2ban-client status sshd
