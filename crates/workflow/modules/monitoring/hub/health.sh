# Runs as the signed-in user: is the hub's service (senvakara-hub, ADR-057) running, and does
# its intake answer an HTTP request on loopback (404 for /, as it answers any path it does not
# serve)? Reads only.
wait=${SV_HEALTH_WAIT:-0}
port="${SV_INTAKE_PORT:-8790}"
bind="${SV_INTAKE_BIND:-127.0.0.1}"
if ! [[ $port =~ ^[0-9]{1,5}$ ]] || ! [[ $bind =~ ^[0-9A-Fa-f.:]{2,45}$ ]]; then
  echo "SV_HEALTH unknown the intake address or port setting is not valid"
  exit 0
fi
if [ ! -f /etc/systemd/system/senvakara-hub.service ] \
  || ! systemctl cat senvakara-hub.service >/dev/null 2>&1; then
  echo "SV_HEALTH absent no hub runs here"
  exit 0
fi
state=unknown; detail="could not read the hub service state"
for ((i = 0; i <= wait; i++)); do
  s=$(systemctl is-active senvakara-hub.service 2>/dev/null || true)
  case "$s" in
    active) state=running ;;
    activating) state=degraded; detail="the hub service is still starting" ;;
    failed) state=failed; detail="the hub service has failed" ;;
    inactive) state=stopped; detail="the hub service is not running" ;;
    *) state=unknown; detail="hub service state: ${s:-unknown}" ;;
  esac
  if [ "$state" = running ]; then
    case $bind in
      127.* | ::1)
        answer=$(timeout 2 bash -c "exec 3<>/dev/tcp/$bind/$port; printf 'GET / HTTP/1.0\r\n\r\n' >&3; head -c 12 <&3" 2>/dev/null || true)
        if [[ $answer == "HTTP/1."?" 404" ]]; then
          detail="the intake answers on port $port"
          break
        fi
        state=degraded; detail="the hub runs, but its intake does not answer on port $port"
        ;;
      *)
        # Only the trusted proxies may reach a bind off loopback, so it is not probed here.
        detail="the hub runs; its intake on $bind port $port takes only the trusted proxies"
        break
        ;;
    esac
  fi
  [ "$SECONDS" -lt "$wait" ] || break
  sleep 1
done
echo "SV_HEALTH $state $detail"
exit 0
