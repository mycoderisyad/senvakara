# Runs as the signed-in user: is the agent service active, can this account reach its
# socket, and is the Docker gate listening where it was installed? Reads only.
wait=${SV_HEALTH_WAIT:-0}
bin=/usr/local/bin/senvakara-agent
socket=/run/senvakara/agent.sock
if ! systemctl cat senvakara-agent >/dev/null 2>&1; then
  echo "SV_HEALTH absent the Senvakara agent is not installed"
  exit 0
fi
state=unknown; detail="could not read the agent service state"
for ((i = 0; i <= wait; i++)); do
  s=$(systemctl is-active senvakara-agent 2>/dev/null || true)
  case "$s" in
    active) state=running; detail="the agent service is active"; [ -S "$socket" ] && break ;;
    activating) state=degraded; detail="the agent service is still starting" ;;
    failed) state=failed; detail="the agent service has failed" ;;
    inactive) state=stopped; detail="the agent service is not running" ;;
    *) state=unknown; detail="agent service state: ${s:-unknown}" ;;
  esac
  [ "$SECONDS" -lt "$wait" ] || break
  sleep 1
done
if [ "$state" = running ]; then
  version=$({ "$bin" version 2>/dev/null || true; } | awk 'NR == 1 { sub(/,$/, "", $2); print $2 }')
  if [ -d /run/senvakara ] && [ ! -x /run/senvakara ]; then
    state=degraded
    detail="agent ${version:-?} runs, but this account is not in the senvakara-agent group yet: sign in again"
  elif [ ! -S "$socket" ]; then
    state=degraded; detail="agent ${version:-?} runs, but its socket is not there yet"
  else
    rc=0
    timeout 5 "$bin" query </dev/null >/dev/null 2>&1 || rc=$?
    case $rc in
      0 | 124) detail="agent ${version:-?} answers on its socket" ;;
      *) state=degraded; detail="agent ${version:-?} runs, but this account cannot connect to its socket" ;;
    esac
  fi
  size=$(stat -c %s /var/lib/senvakara-agent/metrics.db 2>/dev/null || true)
  if [[ $size =~ ^[0-9]+$ ]]; then
    detail="$detail; store $((size / 1048576)) MiB of ${SV_STORE_CAP_MB:-?} MiB"
  fi
  if systemctl cat senvakara-docker-gate.socket >/dev/null 2>&1; then
    if systemctl is-active --quiet senvakara-docker-gate.socket; then
      detail="$detail; Docker gate listening"
    else
      state=degraded; detail="$detail; the Docker gate socket is not listening"
    fi
  fi
fi
echo "SV_HEALTH $state $detail"
exit 0
