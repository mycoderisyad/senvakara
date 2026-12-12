# Runs as the signed-in user: is the agent running as a hub, and does its intake answer an
# HTTP request on loopback (404 for /, as it answers any path it does not serve)? Reads only.
wait=${SV_HEALTH_WAIT:-0}
port="${SV_INTAKE_PORT:-8790}"
bind="${SV_INTAKE_BIND:-127.0.0.1}"
if ! [[ $port =~ ^[0-9]{1,5}$ ]] || ! [[ $bind =~ ^[0-9A-Fa-f.:]{2,45}$ ]]; then
  echo "SV_HEALTH unknown the intake address or port setting is not valid"
  exit 0
fi
if [ ! -f /etc/systemd/system/senvakara-agent.service.d/senvakara-hub.conf ] \
  || ! systemctl cat senvakara-agent >/dev/null 2>&1; then
  echo "SV_HEALTH absent the agent does not run as a hub here"
  exit 0
fi
state=unknown; detail="could not read the agent service state"
for ((i = 0; i <= wait; i++)); do
  s=$(systemctl is-active senvakara-agent 2>/dev/null || true)
  case "$s" in
    active) state=running ;;
    activating) state=degraded; detail="the agent service is still starting" ;;
    failed) state=failed; detail="the agent service has failed" ;;
    inactive) state=stopped; detail="the agent service is not running" ;;
    *) state=unknown; detail="agent service state: ${s:-unknown}" ;;
  esac
  if [ "$state" = running ]; then
    case $bind in
      127.* | ::1)
        answer=$(timeout 2 bash -c "exec 3<>/dev/tcp/$bind/$port; printf 'GET / HTTP/1.0\r\n\r\n' >&3; head -c 12 <&3" 2>/dev/null || true)
        if [[ $answer == "HTTP/1."?" 404" ]]; then
          detail="the intake answers on port $port"
          break
        fi
        state=degraded; detail="the agent runs, but its intake does not answer on port $port"
        ;;
      *)
        # Only the trusted proxies may reach a bind off loopback, so it is not probed here.
        detail="the agent runs; its intake on $bind port $port takes only the trusted proxies"
        break
        ;;
    esac
  fi
  [ "$SECONDS" -lt "$wait" ] || break
  sleep 1
done
echo "SV_HEALTH $state $detail"
exit 0
