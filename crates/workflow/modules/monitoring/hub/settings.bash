# Sourced by check.sh and apply.sh (not run on its own): reads and checks the settings, and
# renders the hub file, the hub unit's network drop-in and the proxy site from them. A refusal
# exits 2 before anything changes. Defines no command that writes.
# The hub runs as its own user and unit, senvakara-hub (ADR-057). Before that it ran inside the
# agent from a drop-in of the agent's unit, with its data in the agent's folder (old_*).
bin=/usr/local/bin/senvakara-agent
agent_conf=/etc/senvakara/agent.json
hub_conf=/etc/senvakara/hub.json
units=/etc/systemd/system
net_dir=$units/senvakara-hub.service.d
net_dropin=$net_dir/network.conf
old_dropin=$units/senvakara-agent.service.d/senvakara-hub.conf
hub_data=/var/lib/senvakara-hub
old_data=/var/lib/senvakara-agent
caddy_site=/etc/caddy/conf.d/senvakara-hub.caddy
nginx_site=/etc/nginx/conf.d/senvakara-hub.conf
agent_exec='ExecStart=/usr/local/bin/senvakara-agent run --config /etc/senvakara/agent.json'
# The write secret hash the agent checks; the hub checks it too (require_agent reads it).
secret=
uptime="${SV_UPTIME_CHECKS:-1}"
errors="${SV_ERROR_INTAKE:-1}"
port="${SV_INTAKE_PORT:-8790}"
bind="${SV_INTAKE_BIND:-127.0.0.1}"
proxies="${SV_TRUSTED_PROXIES:-}"
publish="${SV_PUBLISH:-none}"
domain="${SV_DOMAIN:-}"
cert="${SV_TLS_CERTIFICATE:-}"
cert_key="${SV_TLS_CERTIFICATE_KEY:-}"
store_cap="${SV_HUB_STORE_CAP_MB:-256}"
quota="${SV_ERRORS_PROJECT_QUOTA_MB:-64}"
maps_cap="${SV_SOURCEMAPS_CAP_MB:-64}"

refuse() { echo "$1"; exit 2; }
for f in hub.service hub.socket; do
  [ -f "$SV_MODULE_DIR/$f" ] || refuse "The module file $f was not uploaded. Nothing was changed."
done
in_range() { [[ $1 =~ ^[0-9]{1,5}$ ]] && [ "$1" -ge "$2" ] && [ "$1" -le "$3" ]; }
# Only the characters of an IPv4 or IPv6 address; the hub checks the rest (check-hub).
ip_like() { [[ $1 =~ ^[0-9A-Fa-f.:]{2,45}$ ]] && [[ $1 == *[.:]* ]]; }

for flag in "$uptime" "$errors"; do
  case $flag in 0 | 1) ;; *) refuse "A switch setting is not on or off." ;; esac
done
if [ "$uptime" = 0 ] && [ "$errors" = 0 ]; then
  refuse "Turn on uptime checks, error intake or both."
fi
in_range "$port" 1024 65535 || refuse "The intake port must be 1024 to 65535."
in_range "$store_cap" 16 65536 || refuse "The hub store cap must be 16 to 65536 MiB."
in_range "$quota" 1 4096 || refuse "The quota per error project must be 1 to 4096 MiB."
in_range "$maps_cap" 32 4096 || refuse "The source map cap must be 32 to 4096 MiB."
ip_like "$bind" || refuse "The intake address must be an IP address such as 127.0.0.1."
loopback=0
case $bind in 127.* | ::1) loopback=1 ;; esac
read -ra list <<<"${proxies//,/ }"
[ "${#list[@]}" -le 16 ] || refuse "Name at most 16 trusted proxies."
for p in "${list[@]}"; do
  ip_like "$p" || refuse "A trusted proxy is not an IP address: $p"
done
case $publish in
  none) ;;
  caddy | nginx | cloudflared)
    [ "$loopback" = 1 ] || refuse "A proxy on this host reaches the intake on loopback: leave the intake address at 127.0.0.1."
    [ "${#list[@]}" = 0 ] || refuse "Trusted proxies are for a proxy on another machine; leave them empty with $publish."
    ;;
  *) refuse "Publish must be none, caddy, nginx or cloudflared." ;;
esac
if [ "$publish" = caddy ] || [ "$publish" = nginx ]; then
  [[ $domain =~ ^([A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?\.)+[A-Za-z]{2,63}$ ]] \
    || refuse "Publishing through $publish needs the public name of the hub, such as hub.example.org."
fi
if [ "$publish" = nginx ]; then
  cert=${cert:-/etc/letsencrypt/live/$domain/fullchain.pem}
  cert_key=${cert_key:-/etc/letsencrypt/live/$domain/privkey.pem}
  for f in "$cert" "$cert_key"; do
    if ! [[ $f =~ ^/[A-Za-z0-9._/-]{1,255}$ ]] || [[ $f == *..* ]]; then
      refuse "A certificate path must be an absolute path of letters, digits, '.', '_', '-' and '/'."
    fi
  done
fi
# X-Forwarded-For is read only from a trusted proxy, and only when one is in front.
trust=true
if [ "$publish" = none ] && [ "$loopback" = 1 ] && [ "${#list[@]}" = 0 ]; then trust=false; fi
if [ "${#list[@]}" = 0 ]; then list=(127.0.0.1 ::1); fi
if [[ $bind == *:* ]]; then upstream="[$bind]:$port"; else upstream="$bind:$port"; fi

render_hub() {
  local roles="" json_proxies="" p
  if [ "$uptime" = 1 ]; then roles='"hub_uptime"'; fi
  if [ "$errors" = 1 ]; then roles="${roles:+$roles, }\"hub_errors\""; fi
  for p in "${list[@]}"; do json_proxies="${json_proxies:+$json_proxies, }\"$p\""; done
  printf '{\n  "roles": [%s],\n  "secret_sha256": "%s",\n' "$roles" "$secret"
  printf '  "intake_bind": "%s",\n  "intake_port": %s,\n' "$bind" "$port"
  printf '  "intake_trust_forwarded_for": %s,\n  "intake_trusted_proxies": [%s],\n' "$trust" "$json_proxies"
  printf '  "hub_store_cap_mb": %s,\n  "errors_project_quota_mb": %s,\n  "sourcemaps_cap_mb": %s\n}\n' \
    "$store_cap" "$quota" "$maps_cap"
}

# The hub's unit allows loopback only; this opens what the chosen settings need beyond it.
render_network() {
  printf '# Installed by Senvakara (monitoring.hub). Change it there: the next run replaces this file.\n'
  printf '# Opens only the network the hub needs beyond loopback.\n[Service]\n'
  if [ "$uptime" = 1 ]; then
    printf '# Uptime checks reach the addresses they are given; the intake still accepts\n'
    printf '# only loopback and the trusted proxies.\nIPAddressAllow=any\n'
  elif [ "$loopback" = 0 ]; then
    printf '# The proxies in front of the intake.\nIPAddressAllow=%s\n' "${list[*]}"
  else
    printf '# Loopback only: nothing is added.\n'
  fi
}

caddy_path() {
  printf '\thandle %s {\n\t\trequest_body {\n\t\t\tmax_size %s\n\t\t}\n' "$1" "$2"
  printf '\t\treverse_proxy %s\n\t}\n' "$upstream"
}

render_caddy() {
  printf '# Written by Senvakara (monitoring.hub). Change it there: the next run replaces this file.\n'
  printf '# Only the intake paths reach the hub, each with its body cap; anything else is 404.\n'
  printf '%s {\n' "$domain"
  if [ "$uptime" = 1 ]; then caddy_path '/hb/*' 16KiB; fi
  if [ "$errors" = 1 ]; then
    caddy_path '/api/0/organizations/*' 9MiB
    caddy_path '/api/*' 1MiB
  fi
  printf '\thandle {\n\t\trespond 404\n\t}\n}\n'
}

nginx_path() {
  printf '    location %s {\n        client_max_body_size %s;\n' "$1" "$2"
  printf '        proxy_pass http://%s;\n' "$upstream"
  printf '        proxy_set_header Host $host;\n'
  printf '        proxy_set_header X-Forwarded-For $remote_addr;\n'
  printf '        proxy_set_header X-Forwarded-Proto $scheme;\n    }\n'
}

render_nginx() {
  printf '# Written by Senvakara (monitoring.hub). Change it there: the next run replaces this file.\n'
  printf '# Only the intake paths reach the hub, each with its body cap; anything else is 404.\n'
  printf 'server {\n    listen 443 ssl;\n    listen [::]:443 ssl;\n    server_name %s;\n' "$domain"
  printf '    ssl_certificate %s;\n    ssl_certificate_key %s;\n' "$cert" "$cert_key"
  printf '    client_max_body_size 1m;\n'
  if [ "$uptime" = 1 ]; then nginx_path /hb/ 16k; fi
  if [ "$errors" = 1 ]; then
    nginx_path /api/0/organizations/ 9m
    nginx_path /api/ 1m
  fi
  printf '    location / {\n        return 404;\n    }\n}\n'
}

# The agent must be installed by monitoring.agent and start from its own unit line: the hub
# uses its binary, and its socket is for the agent's user. check-hub (agents from ADR-057 on)
# also checks the settings with the hub's own rules, so nothing is written that it would refuse.
require_agent() {
  local out rc=0
  if [ ! -x "$bin" ] || [ ! -f "$units/senvakara-agent.service" ] || [ ! -f "$agent_conf" ]; then
    refuse "The monitoring agent is not installed: add and run monitoring.agent first."
  fi
  if ! grep -qxF "$agent_exec" "$units/senvakara-agent.service"; then
    refuse "The agent unit does not start the agent as monitoring.agent writes it; run monitoring.agent again."
  fi
  secret=$(sed -n 's/^  "secret_sha256": "\([0-9a-f]\{64\}\)"$/\1/p' "$agent_conf")
  if ! [[ $secret =~ ^[0-9a-f]{64}$ ]]; then
    refuse "The agent configuration holds no write secret hash; run monitoring.agent again."
  fi
  out=$(render_hub | "$bin" check-hub --config /dev/stdin 2>&1) || rc=$?
  case $rc in
    0) ;;
    2) refuse "The installed agent cannot run the hub as its own service; update it with monitoring.agent first." ;;
    *) refuse "The hub refused these settings: $(printf '%s' "$out" | tail -n 1)" ;;
  esac
}

# The hub's data moves from the agent's folder once (apply.sh). Two stores would mean one of
# them is lost, so that is left to the operator.
require_one_store() {
  if [ -e "$old_data/hub.db" ] && [ -e "$hub_data/hub.db" ]; then
    refuse "Hub data is in both $old_data/hub.db and $hub_data/hub.db. Keep one (with its -wal and -shm files) and run again. Nothing was changed."
  fi
}

require_proxy() {
  case $publish in
    caddy)
      command -v caddy >/dev/null && [ -f /etc/caddy/Caddyfile ] \
        || refuse "Caddy is not installed: add the Caddy node first, or publish another way."
      ;;
    nginx)
      command -v nginx >/dev/null && [ -d /etc/nginx/conf.d ] \
        || refuse "nginx is not installed: add the nginx node first, or publish another way."
      [ -f "$cert" ] && [ -f "$cert_key" ] \
        || refuse "The TLS certificate $cert or its key is not there; get one first (for example with certbot)."
      ;;
    cloudflared)
      [ -f "$units/senvakara-cloudflared.service" ] \
        || refuse "The Cloudflare tunnel is not installed: add the Cloudflare Tunnel node first."
      ;;
  esac
}
