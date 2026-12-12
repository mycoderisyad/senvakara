# Turns the hub off: takes down the proxy sites this module wrote, stops and removes the hub's
# service, socket, network drop-in, hub file and account, and (for an install from before
# ADR-057) the agent's old hub drop-in. The agent itself is left as it is. The hub's data
# (checks, results, error events, source maps) stays in hub.db; the last lines say where.
export LC_ALL=C
units=/etc/systemd/system
hub_data=/var/lib/senvakara-hub
old_data=/var/lib/senvakara-agent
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
systemctl disable --now senvakara-hub.service senvakara-hub.socket 2>/dev/null || true
rm -f "$units/senvakara-hub.service" "$units/senvakara-hub.socket" \
  "$units/senvakara-hub.service.d/network.conf" /etc/senvakara/hub.json
rmdir "$units/senvakara-hub.service.d" 2>/dev/null || true
old_dropin_dir=$units/senvakara-agent.service.d
restart_agent=0
if [ -e "$old_dropin_dir/senvakara-hub.conf" ]; then
  rm -f "$old_dropin_dir/senvakara-hub.conf"
  rmdir "$old_dropin_dir" 2>/dev/null || true
  restart_agent=1
fi
systemctl daemon-reload
if [ "$restart_agent" = 1 ] && systemctl is-active --quiet senvakara-agent; then
  systemctl restart senvakara-agent
fi
# The data outlives the account: its folder goes to root first, so a later account that is
# given the same uid cannot read it. A new install hands it back (apply.sh).
rmdir "$hub_data" 2>/dev/null || true
if [ -d "$hub_data" ]; then chown root:root "$hub_data"; chmod 0700 "$hub_data"; fi
if getent passwd senvakara-hub >/dev/null; then userdel senvakara-hub; fi
if getent group senvakara-hub >/dev/null; then groupdel senvakara-hub; fi
echo "The hub was turned off and its service and account removed; the agent was left as it was."
left=0
for dir in "$hub_data" "$old_data"; do
  if ls "$dir"/hub.db* >/dev/null 2>&1; then
    left=1
    echo "The hub's data was left in $dir/hub.db. To delete it:"
    echo "sudo rm -f $dir/hub.db $dir/hub.db-wal $dir/hub.db-shm"
  fi
done
if [ "$left" = 0 ]; then
  echo "The hub left no data in $hub_data."
fi
