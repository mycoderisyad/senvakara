# Answer for the user without sudo: is what this deployment started running, and which commit
# was deployed. No docker CLI (the user may not be in the docker group): compose mode can only
# tell whether Docker runs.
export LC_ALL=C
wait=${SV_HEALTH_WAIT:-0}
name=$SV_NAME
marker=/opt/senvakara/deploy/$name/deployed
sha=$(head -n 1 "$marker" 2>/dev/null || true)
if ! [[ "$sha" =~ ^[0-9a-f]{40,64}$ ]]; then
  echo "SV_HEALTH stopped no build of this deployment has finished yet"
  exit 0
fi
at=${sha:0:7}
if [ "$SV_MODE" = compose ]; then
  if ! systemctl is-active --quiet docker; then
    echo "SV_HEALTH stopped $at was deployed, but the Docker service is not running"
  else
    echo "SV_HEALTH unknown $at was deployed and Docker runs; add a Docker container node to watch the app itself"
  fi
  exit 0
fi
if [ -z "${SV_UNIT:-}" ]; then
  echo "SV_HEALTH unknown $at was built; name a restart unit or add a monitoring node to watch what the command started"
  exit 0
fi
state=unknown; detail="could not read the state of $SV_UNIT"
for ((i = 0; i <= wait; i++)); do
  s=$(systemctl is-active "$SV_UNIT" 2>/dev/null || true)
  case "$s" in
    active) state=running; detail="$SV_UNIT is active at $at"; break ;;
    activating | reloading) state=degraded; detail="$SV_UNIT is still starting at $at" ;;
    failed) state=stopped; detail="$SV_UNIT has failed at $at" ;;
    inactive) state=stopped; detail="$SV_UNIT is not running at $at" ;;
    *) state=unknown; detail="$SV_UNIT state: ${s:-unknown} at $at" ;;
  esac
  [ "$SECONDS" -lt "$wait" ] || break
  sleep 1
done
echo "SV_HEALTH $state $detail"
exit 0
