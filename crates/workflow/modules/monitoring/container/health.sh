# Read-only. Asks Docker for the container's state as the signed-in user; never sudo.
export LC_ALL=C
name=$SV_NAME
if ! command -v docker >/dev/null 2>&1; then
  echo "SV_HEALTH stopped Docker is not installed on the host"
  exit 0
fi
rc=0
format='{{.State.Status}} {{.State.ExitCode}} {{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}'
out=$(docker inspect --type container --format "$format" "$name" 2>&1) || rc=$?
if [ "$rc" -ne 0 ]; then
  last=$(printf '%s\n' "$out" | tail -n 1)
  case "$out" in
    *"permission denied"*) echo "SV_HEALTH unknown the signed-in user may not read Docker's state (not in the docker group)" ;;
    *"No such"*) echo "SV_HEALTH stopped there is no container named $name" ;;
    *"Cannot connect to the Docker daemon"*) echo "SV_HEALTH stopped the Docker service is not running" ;;
    *) echo "SV_HEALTH unknown docker inspect failed: $last" ;;
  esac
  exit 0
fi
status="" code="" health=""
read -r status code health <<<"$out" || true
case "$status" in
  running)
    case "$health" in
      unhealthy) echo "SV_HEALTH degraded container $name is running but its health check says unhealthy" ;;
      starting) echo "SV_HEALTH degraded container $name is running; its health check is still starting" ;;
      healthy) echo "SV_HEALTH running container $name is running and healthy" ;;
      *) echo "SV_HEALTH running container $name is running" ;;
    esac
    ;;
  restarting | paused) echo "SV_HEALTH degraded container $name is $status" ;;
  exited) echo "SV_HEALTH stopped container $name exited with code $code" ;;
  created) echo "SV_HEALTH stopped container $name was created but never started" ;;
  dead | removing) echo "SV_HEALTH stopped container $name is $status" ;;
  *) echo "SV_HEALTH unknown container $name is ${status:-in no known state}" ;;
esac
exit 0
