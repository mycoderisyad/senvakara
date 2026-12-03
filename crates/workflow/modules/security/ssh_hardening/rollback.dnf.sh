# Fedora / RHEL family. Run by the host itself (a systemd timer) when
# Senvakara could not sign in again after the change, or at once when the
# apply failed: put the previous sshd files back and reload sshd first (that
# is what lets the old way in again), then take away the firewalld port
# rules and the SELinux port label that apply.dnf.sh recorded as its own.
# Nothing it did not record is removed. Best effort: one failed step must
# not stop the others; each record is deleted once handled, so a second run
# changes nothing.
set +e
export LC_ALL=C
conf=/etc/ssh/sshd_config.d/00-senvakara-hardening.conf
main=/etc/ssh/sshd_config

[ -f "$SV_GUARD_DIR/sshd_config" ] && cp -a "$SV_GUARD_DIR/sshd_config" "$main"
if [ -f "$SV_GUARD_DIR/drop-in" ]; then
  cp -a "$SV_GUARD_DIR/drop-in" "$conf"
elif [ -e "$SV_GUARD_DIR/drop-in.absent" ]; then
  rm -f "$conf"
fi
# The copies keep their labels (cp -a); relabel anyway so sshd can read them.
if command -v selinuxenabled >/dev/null 2>&1 && selinuxenabled; then
  restorecon "$main"
  [ -f "$conf" ] && restorecon "$conf"
fi
systemctl try-reload-or-restart sshd

if [ -f "$SV_GUARD_DIR/firewalld-added" ]; then
  running=no
  firewall-cmd --state >/dev/null 2>&1 && running=yes
  while read -r mode zone rule; do
    case "$mode:$running" in
      runtime:yes) firewall-cmd --zone="$zone" --remove-port="$rule" ;;
      permanent:yes) firewall-cmd --permanent --zone="$zone" --remove-port="$rule" ;;
      permanent:no) firewall-offline-cmd --zone="$zone" --remove-port="$rule" ;;
    esac
  done <"$SV_GUARD_DIR/firewalld-added"
  rm -f "$SV_GUARD_DIR/firewalld-added"
fi

if [ -f "$SV_GUARD_DIR/selinux-added" ]; then
  semanage port -d -t ssh_port_t -p tcp "$(cat "$SV_GUARD_DIR/selinux-added")"
  rm -f "$SV_GUARD_DIR/selinux-added"
fi

logger -t senvakara "SSH settings rolled back: Senvakara did not sign in again in time"
