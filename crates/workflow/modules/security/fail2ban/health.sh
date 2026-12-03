# Read-only. Reports whether the fail2ban service is active. Whether the
# sshd jail is loaded needs root (fail2ban-client), so check.sh says that.
w=${SV_HEALTH_WAIT:-0}
if ! systemctl cat fail2ban >/dev/null 2>&1; then
  echo "SV_HEALTH absent fail2ban is not installed"
  exit 0
fi
state=unknown
while :; do
  state=$(systemctl is-active fail2ban 2>/dev/null || true)
  if [ "$state" = active ]; then
    echo "SV_HEALTH running fail2ban is active"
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
