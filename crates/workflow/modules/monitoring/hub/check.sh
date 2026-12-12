# Read-only. Up to date when the hub runs as its own service (ADR-057): the senvakara-hub user,
# the hub file, the hub's units and network drop-in and (when publishing through Caddy or
# nginx) the proxy site are as apply.sh writes them, nothing of a hub is left in the agent,
# and the hub runs and holds the intake port. Exit 2, changing nothing, when a setting is
# refused, the agent is missing or too old to run the hub, the chosen proxy is not installed,
# or hub data is in both the agent's folder and the hub's.
export LC_ALL=C
if [ -z "${SV_MODULE_DIR:-}" ] || [ ! -f "$SV_MODULE_DIR/settings.bash" ]; then
  echo "The module file settings.bash was not uploaded. Nothing was checked."
  exit 2
fi
# shellcheck source=settings.bash
. "$SV_MODULE_DIR/settings.bash"
require_agent
require_proxy
require_one_store

# True when both files exist and hold the same bytes. Uses sha256sum: cmp is not on a
# minimal Rocky or Fedora.
same_file() {
  [ -f "$1" ] && [ -f "$2" ] && [ "$(sha256sum <"$1")" = "$(sha256sum <"$2")" ]
}
if [ -e "$old_dropin" ]; then
  echo "The hub still runs inside the agent, as before ADR-057; it moves to its own service."; exit 10
fi
if [ -e "$old_data/hub.db" ]; then
  echo "The hub's data is still in $old_data; it moves to $hub_data."; exit 10
fi
if ! getent passwd senvakara-hub >/dev/null || ! getent group senvakara-hub >/dev/null; then
  echo "The senvakara-hub user is missing."; exit 10
fi
if [ "$(stat -c '%a %U %G' "$hub_data" 2>/dev/null || true)" != "700 senvakara-hub senvakara-hub" ]; then
  echo "The hub's data folder is missing or has the wrong owner."; exit 10
fi
if [ "$(cat "$hub_conf" 2>/dev/null)" != "$(render_hub)" ] \
  || [ "$(stat -c '%a %U %G' "$hub_conf" 2>/dev/null || true)" != "640 root senvakara-hub" ]; then
  echo "The hub settings are not written yet or differ."; exit 10
fi
if ! same_file "$SV_MODULE_DIR/hub.socket" "$units/senvakara-hub.socket" \
  || ! same_file "$SV_MODULE_DIR/hub.service" "$units/senvakara-hub.service"; then
  echo "The hub's service is not written yet or differs."; exit 10
fi
if [ "$(cat "$net_dropin" 2>/dev/null)" != "$(render_network)" ]; then
  echo "The hub's network is not set up yet or differs."; exit 10
fi
case $publish in
  caddy)
    if [ "$(cat "$caddy_site" 2>/dev/null)" != "$(render_caddy)" ]; then
      echo "The Caddy site of the hub is not written yet or differs."; exit 10
    fi
    if ! grep -qs '^import /etc/caddy/conf.d/\*.caddy$' /etc/caddy/Caddyfile; then
      echo "/etc/caddy/Caddyfile does not import the Senvakara site folder."; exit 10
    fi
    ;;
  nginx)
    if [ "$(cat "$nginx_site" 2>/dev/null)" != "$(render_nginx)" ]; then
      echo "The nginx site of the hub is not written yet or differs."; exit 10
    fi
    ;;
esac
if [ "$publish" != caddy ] && [ -e "$caddy_site" ]; then
  echo "The Caddy site of the hub is there but not wanted."; exit 10
fi
if [ "$publish" != nginx ] && [ -e "$nginx_site" ]; then
  echo "The nginx site of the hub is there but not wanted."; exit 10
fi
for unit in senvakara-hub.socket senvakara-hub.service; do
  if ! systemctl is-enabled --quiet "$unit" || ! systemctl is-active --quiet "$unit"; then
    echo "The hub's unit $unit is not enabled and running."; exit 10
  fi
done
pid=$(systemctl show -p MainPID --value senvakara-hub.service 2>/dev/null || true)
if ! [[ $pid =~ ^[1-9][0-9]*$ ]] || [[ $(ss -Hltnp "sport = :$port" 2>/dev/null) != *"pid=$pid,"* ]]; then
  echo "The hub does not hold intake port $port yet."; exit 10
fi
echo "The hub runs as senvakara-hub and listens on $upstream (publish: $publish)."
