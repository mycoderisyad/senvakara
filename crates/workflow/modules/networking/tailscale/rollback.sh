# Run by the host itself (a systemd timer) when Senvakara could not sign in again after
# the change: put the Tailscale settings back the way they were.
# Best effort: one failed step must not stop the others.
set +e
export LC_ALL=C

# apply.sh stopped before it changed Tailscale: there is nothing to undo.
[ -f "$SV_GUARD_DIR/was" ] || exit 0
if [ "$(cat "$SV_GUARD_DIR/was")" = signed-out ]; then
  # It was not signed in before: take it off the tailnet again, keeping its state.
  tailscale down
else
  tailscale set --hostname="$(cat "$SV_GUARD_DIR/hostname")" \
    --accept-routes="$(cat "$SV_GUARD_DIR/routes")" \
    --ssh="$(cat "$SV_GUARD_DIR/ssh")"
fi
logger -t senvakara "Tailscale rolled back: Senvakara did not sign in again in time"
