# Read-only. Up to date when the hub file, the agent unit's drop-in and (when publishing
# through Caddy or nginx) the proxy site are as apply.sh writes them, and the agent runs and
# listens on the intake port. Exit 2, changing nothing, when a setting is refused, the agent
# is missing or too old to run a hub, or the chosen proxy is not installed.
export LC_ALL=C
if [ -z "${SV_MODULE_DIR:-}" ] || [ ! -f "$SV_MODULE_DIR/settings.bash" ]; then
  echo "The module file settings.bash was not uploaded. Nothing was checked."
  exit 2
fi
# shellcheck source=settings.bash
. "$SV_MODULE_DIR/settings.bash"
require_agent
require_proxy

if [ "$(cat "$hub_conf" 2>/dev/null)" != "$(render_hub)" ] \
  || [ "$(stat -c '%a %U %G' "$hub_conf" 2>/dev/null || true)" != "640 root senvakara-agent" ]; then
  echo "The hub settings are not written yet or differ."; exit 10
fi
if [ "$(cat "$dropin" 2>/dev/null)" != "$(render_dropin)" ]; then
  echo "The agent does not start as a hub yet."; exit 10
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
if ! systemctl is-active --quiet senvakara-agent; then
  echo "The agent service is not running."; exit 10
fi
if [[ $(systemctl show -p ExecStart --value senvakara-agent 2>/dev/null || true) != *--hub-config* ]]; then
  echo "The agent runs without its hub settings: it needs a restart."; exit 10
fi
if [ -z "$(ss -Hltn "sport = :$port" 2>/dev/null)" ]; then
  echo "The agent does not listen on intake port $port yet."; exit 10
fi
echo "The hub listens on $upstream (publish: $publish)."
