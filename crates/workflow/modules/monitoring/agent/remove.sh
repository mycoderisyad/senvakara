# Stops and removes the agent, its Docker gate, units, configuration and service accounts, and
# a hub on this host (monitoring.hub) with its proxy sites: the hub's socket belongs to the
# agent's user. The collected data stays in /var/lib/senvakara-agent and the hub's in
# /var/lib/senvakara-hub; the last lines say how to delete it.
export LC_ALL=C
data=/var/lib/senvakara-agent
hub_data=/var/lib/senvakara-hub
units=/etc/systemd/system
# A hub's proxy sites go first, while the hub (or, before ADR-057, the agent) still holds the
# intake port: a site left behind would hand public intake traffic (DSN keys, upload and
# heartbeat tokens) to any local user who binds the freed port.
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
systemctl disable --now senvakara-docker-gate.socket 2>/dev/null || true
systemctl stop 'senvakara-docker-gate@*.service' 2>/dev/null || true
systemctl disable --now senvakara-agent 2>/dev/null || true
rm -f "$units/senvakara-agent.service" "$units/senvakara-docker-gate.socket" "$units/senvakara-docker-gate@.service"
# The hub (monitoring.hub): its units, network drop-in and settings, and the drop-in that ran
# it inside the agent before ADR-057.
rm -f "$units/senvakara-hub.service" "$units/senvakara-hub.socket" \
  "$units/senvakara-hub.service.d/network.conf" /etc/senvakara/hub.json \
  "$units/senvakara-agent.service.d/senvakara-hub.conf"
rmdir "$units/senvakara-hub.service.d" "$units/senvakara-agent.service.d" 2>/dev/null || true
systemctl daemon-reload
rm -f /usr/local/bin/senvakara-agent /usr/local/bin/.senvakara-agent.new /etc/senvakara/agent.json
rm -f /etc/senvakara/.agent.json.*
rmdir /etc/senvakara 2>/dev/null || true
rmdir /run/senvakara-gate 2>/dev/null || true
# The data outlives the account: its folder goes to root first, so a later account that is
# given the same uid cannot read it. A new install hands it back (apply.sh).
rmdir "$hub_data" 2>/dev/null || true
for dir in "$data" "$hub_data"; do
  if [ -d "$dir" ]; then chown root:root "$dir"; chmod 0700 "$dir"; fi
done
for account in senvakara-hub senvakara-gate senvakara-agent; do
  if getent passwd "$account" >/dev/null; then userdel "$account"; fi
  if getent group "$account" >/dev/null; then groupdel "$account"; fi
done
echo "The agent, its Docker gate, the hub and their accounts were removed."
if [ -d "$data" ]; then
  echo "The agent's data (samples and log positions) was left in $data. To delete it: sudo rm -r $data"
else
  echo "The agent left no data in $data."
fi
if [ -d "$hub_data" ]; then
  echo "The hub's data was left in $hub_data. To delete it: sudo rm -r $hub_data"
fi
