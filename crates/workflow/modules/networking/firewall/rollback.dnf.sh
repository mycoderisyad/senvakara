# Fedora / RHEL family. Run by the host itself (a systemd timer) when
# Senvakara could not sign in again after the change, or at once when the
# apply failed: put firewalld back the way it was. Best effort: one failed
# step must not stop the others. Running it twice gives the same result.
set +e
export LC_ALL=C

# apply.dnf.sh stopped before it recorded anything: there is nothing to undo.
[ -f "$SV_GUARD_DIR/was" ] || exit 0
was=$(cat "$SV_GUARD_DIR/was")
was_enabled=$(cat "$SV_GUARD_DIR/was-enabled" 2>/dev/null)

if [ "$was" != active ]; then
  # Not filtering before: stop at once, which opens the host again.
  systemctl stop firewalld
  # With CleanupOnExit=no firewalld leaves its nftables tables behind.
  if command -v nft >/dev/null 2>&1 && ! systemctl is-active --quiet firewalld; then
    for family in inet ip ip6; do
      nft delete table "$family" firewalld 2>/dev/null
    done
  fi
fi

# The saved configuration (zones, firewalld.conf) from before the change.
if [ -d "$SV_GUARD_DIR/etc-firewalld" ]; then
  rm -rf /etc/firewalld.senvakara-restore
  if cp -a "$SV_GUARD_DIR/etc-firewalld" /etc/firewalld.senvakara-restore; then
    rm -rf /etc/firewalld
    mv /etc/firewalld.senvakara-restore /etc/firewalld
  fi
  if command -v selinuxenabled >/dev/null 2>&1 && selinuxenabled; then
    restorecon -R /etc/firewalld
  fi
fi

if [ "$was" = active ]; then
  # A reload makes the restored files the running rules (runtime-only rules
  # added since, by anyone, are dropped with it).
  if systemctl is-active --quiet firewalld; then
    firewall-cmd --reload
  else
    systemctl start firewalld
  fi
fi
if [ "$was_enabled" = enabled ]; then
  systemctl enable firewalld
else
  systemctl disable firewalld
fi
logger -t senvakara "Firewall rolled back: Senvakara did not sign in again in time"
