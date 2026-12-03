# Read-only. Fedora / Rocky / AlmaLinux: reports whether the fail2ban service
# is active, and degraded when Senvakara's jail bans through firewalld while
# firewalld is not running (bans could not be applied).
w=${SV_HEALTH_WAIT:-0}
if ! systemctl cat fail2ban >/dev/null 2>&1; then
  echo "SV_HEALTH absent fail2ban is not installed"
  exit 0
fi
jail=/etc/fail2ban/jail.d/senvakara-sshd.local
state=unknown
while :; do
  state=$(systemctl is-active fail2ban 2>/dev/null || true)
  if [ "$state" = active ]; then
    if grep -qx 'banaction = firewallcmd-rich-rules' "$jail" 2>/dev/null && ! systemctl is-active --quiet firewalld; then
      echo "SV_HEALTH degraded fail2ban is active, but firewalld, which applies its bans, is not running"
    else
      echo "SV_HEALTH running fail2ban is active"
    fi
    exit 0
  fi
  [ "$SECONDS" -lt "$w" ] || break
  sleep 2
done
case "$state" in
  failed) echo "SV_HEALTH failed fail2ban failed" ;;
  activating) echo "SV_HEALTH degraded fail2ban is still starting" ;;
  inactive | deactivating) echo "SV_HEALTH stopped fail2ban is not running" ;;
  *) echo "SV_HEALTH unknown fail2ban state: ${state:-none}" ;;
esac
exit 0
