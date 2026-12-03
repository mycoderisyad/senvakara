# Read-only. Reports whether valkey-server is active and answers on its TCP port.
w=${SV_HEALTH_WAIT:-0}
if ! systemctl cat valkey-server >/dev/null 2>&1; then
  echo "SV_HEALTH absent valkey-server is not installed"
  exit 0
fi
port=${SV_PORT:-6379}
state=unknown
t=0
while :; do
  state=$(systemctl is-active valkey-server 2>/dev/null || true)
  if [ "$state" = active ] && timeout 2 bash -c ": >/dev/tcp/127.0.0.1/$port" 2>/dev/null; then
    echo "SV_HEALTH running Valkey answers on port $port"
    exit 0
  fi
  [ "$SECONDS" -lt "$w" ] || break
  sleep 2; t=$((t + 2))
done
case "$state" in
  active) echo "SV_HEALTH degraded valkey-server is active but port $port does not answer" ;;
  activating) echo "SV_HEALTH degraded valkey-server is still starting" ;;
  failed) echo "SV_HEALTH failed valkey-server failed" ;;
  inactive) echo "SV_HEALTH stopped valkey-server is not running" ;;
  *) echo "SV_HEALTH unknown valkey-server state: ${state:-none}" ;;
esac
exit 0
