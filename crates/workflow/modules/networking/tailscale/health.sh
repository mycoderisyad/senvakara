# Runs as the signed-in user: is tailscaled active and does tailscale0 carry a Tailscale
# address (fd7a:115c:a1e0::/48, or a local 100.64.0.0/10 address)? Both are read from
# /proc and /sys, which need no root.
wait=${SV_HEALTH_WAIT:-0}
if ! systemctl cat tailscaled >/dev/null 2>&1; then
  echo "SV_HEALTH absent tailscaled is not installed"
  exit 0
fi

has_address() {
  local addr dev a b c ip=""
  if [ -r /proc/net/if_inet6 ]; then
    while read -r addr _ _ _ _ dev; do
      if [ "$dev" = tailscale0 ] && [ "${addr:0:12}" = fd7a115ca1e0 ]; then return 0; fi
    done </proc/net/if_inet6
  fi
  if [ -r /proc/net/fib_trie ]; then
    while read -r a b c _; do
      if [ "$a" = "|--" ]; then
        ip=$b
      elif [ "$a" = /32 ] && [ "$c" = LOCAL ] && [[ "$ip" =~ ^100\.([0-9]+)\. ]]; then
        if [ "${BASH_REMATCH[1]}" -ge 64 ] && [ "${BASH_REMATCH[1]}" -le 127 ]; then return 0; fi
      fi
    done </proc/net/fib_trie
  fi
  return 1
}

state=unknown; detail="could not read the service state"
for ((i = 0; i <= wait; i++)); do
  s=$(systemctl is-active tailscaled 2>/dev/null || true)
  case "$s" in
    active)
      if [ ! -e /sys/class/net/tailscale0 ]; then
        state=degraded; detail="tailscaled is active but the tailscale0 interface is missing"
      elif has_address; then
        state=running; detail="tailscaled is active and this machine has a Tailscale address"; break
      else
        state=degraded; detail="tailscaled is active but this machine is not signed in or is switched off"
      fi ;;
    activating) state=degraded; detail="tailscaled is still starting" ;;
    failed) state=failed; detail="tailscaled has failed" ;;
    inactive) state=stopped; detail="tailscaled is not running" ;;
    *) state=unknown; detail="tailscaled state: ${s:-unknown}" ;;
  esac
  [ "$SECONDS" -lt "$wait" ] || break
  sleep 1
done
echo "SV_HEALTH $state $detail"
exit 0
