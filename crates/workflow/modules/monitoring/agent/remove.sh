# Stops and removes the agent, its Docker gate, units, configuration (a hub's too, with its
# proxy sites) and service accounts.
# The collected data stays in /var/lib/senvakara-agent; the last line says how to delete it.
export LC_ALL=C
data=/var/lib/senvakara-agent
units=/etc/systemd/system
# A hub's proxy sites go first, while the agent still holds the intake port: a site left
# behind would hand public intake traffic (DSN keys, upload and heartbeat tokens) to any
# local user who binds the freed port.
for proxy in caddy nginx; do
  site=/etc/caddy/conf.d/senvakara-hub.caddy
  if [ "$proxy" = nginx ]; then site=/etc/nginx/conf.d/senvakara-hub.conf; fi
  [ -e "$site" ] || continue
  rm -f "$site"
  if systemctl is-active --quiet "$proxy"; then
    systemctl reload "$proxy" || echo "$proxy did not reload; its own check says why."
  fi
done
systemctl disable --now senvakara-docker-gate.socket 2>/dev/null || true
systemctl stop 'senvakara-docker-gate@*.service' 2>/dev/null || true
systemctl disable --now senvakara-agent 2>/dev/null || true
rm -f "$units/senvakara-agent.service" "$units/senvakara-docker-gate.socket" "$units/senvakara-docker-gate@.service"
# A hub (monitoring.hub) runs on this agent only: its drop-in and settings go too.
rm -f "$units/senvakara-agent.service.d/senvakara-hub.conf" /etc/senvakara/hub.json
rmdir "$units/senvakara-agent.service.d" 2>/dev/null || true
systemctl daemon-reload
rm -f /usr/local/bin/senvakara-agent /usr/local/bin/.senvakara-agent.new /etc/senvakara/agent.json
rm -f /etc/senvakara/.agent.json.*
rmdir /etc/senvakara 2>/dev/null || true
rmdir /run/senvakara-gate 2>/dev/null || true
# The data outlives the account: its folder goes to root first, so a later account that is
# given the same uid cannot read it. A new install hands it back (apply.sh).
if [ -d "$data" ]; then chown root:root "$data"; chmod 0700 "$data"; fi
for account in senvakara-gate senvakara-agent; do
  if getent passwd "$account" >/dev/null; then userdel "$account"; fi
  if getent group "$account" >/dev/null; then groupdel "$account"; fi
done
echo "The agent, its Docker gate and their accounts were removed."
if [ -d "$data" ]; then
  echo "The agent's data (samples and log positions) was left in $data. To delete it: sudo rm -r $data"
else
  echo "The agent left no data in $data."
fi
