# Turns the hub off: removes the hub file, the agent unit's drop-in and the proxy sites this
# module wrote, then restarts the agent as a plain collector. The hub's data (checks, results,
# error events, source maps) stays in hub.db; the last lines say how to delete it.
export LC_ALL=C
data=/var/lib/senvakara-agent
# The proxy sites go first, while the hub still holds the intake port: a site left behind
# would hand public intake traffic to any local user who binds the freed port.
for proxy in caddy nginx; do
  site=/etc/caddy/conf.d/senvakara-hub.caddy
  if [ "$proxy" = nginx ]; then site=/etc/nginx/conf.d/senvakara-hub.conf; fi
  [ -e "$site" ] || continue
  rm -f "$site"
  if systemctl is-active --quiet "$proxy"; then
    systemctl reload "$proxy" || echo "$proxy did not reload; its own check says why."
  fi
done
dropin_dir=/etc/systemd/system/senvakara-agent.service.d
rm -f /etc/senvakara/hub.json "$dropin_dir/senvakara-hub.conf"
rmdir "$dropin_dir" 2>/dev/null || true
systemctl daemon-reload
if systemctl is-active --quiet senvakara-agent; then
  systemctl restart senvakara-agent
fi
echo "The hub was turned off; the agent runs as a collector, if it is installed."
if ls "$data"/hub.db* >/dev/null 2>&1; then
  echo "The hub's data was left in $data/hub.db. To delete it:"
  echo "sudo rm -f $data/hub.db $data/hub.db-wal $data/hub.db-shm"
else
  echo "The hub left no data in $data."
fi
