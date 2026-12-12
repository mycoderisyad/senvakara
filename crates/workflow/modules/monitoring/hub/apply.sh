# Turns the installed agent into a hub: writes the hub file, a drop-in that starts the agent
# with it and opens only the network the hub needs, and (when chosen) a proxy site that
# publishes the intake paths only. Every refusal comes before the first change. The agent
# checks the settings itself (check-config) before they are written. Opens no firewall port
# and downloads nothing. Writes only what differs, so a second run changes nothing.
export LC_ALL=C
if [ -z "${SV_MODULE_DIR:-}" ] || [ ! -f "$SV_MODULE_DIR/settings.bash" ]; then
  echo "The module file settings.bash was not uploaded. Nothing was changed."
  exit 2
fi
# shellcheck source=settings.bash
. "$SV_MODULE_DIR/settings.bash"
require_agent
require_proxy

changed=0
restart=0
# True when both files exist and hold the same bytes. Uses sha256sum: cmp is not on a
# minimal Rocky or Fedora.
same_file() {
  [ -f "$1" ] && [ -f "$2" ] && [ "$(sha256sum <"$1")" = "$(sha256sum <"$2")" ]
}
# Writes stdin to $1 with mode $2 and owner $3 when the text differs; true when it wrote.
put() {
  local tmp
  tmp=$(mktemp)
  cat >"$tmp"
  if same_file "$tmp" "$1" && [ "$(stat -c '%a %U:%G' "$1")" = "$2 $3" ]; then
    rm -f "$tmp"
    return 1
  fi
  install -m "$2" -o "${3%%:*}" -g "${3##*:}" "$tmp" "$1"
  rm -f "$tmp"
  return 0
}

if render_hub | put "$hub_conf" 640 root:senvakara-agent; then restart=1; fi
install -d -m 0755 "$dropin_dir"
if render_dropin | put "$dropin" 644 root:root; then
  systemctl daemon-reload
  restart=1
fi
if [ "$restart" = 1 ] || ! systemctl is-active --quiet senvakara-agent; then
  systemctl restart senvakara-agent
  changed=1
fi

# --- The proxy --------------------------------------------------------------------------
caddy_ok() { caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile; }
nginx_ok() { nginx -t; }
# Writes the site $2 from render function $1 when it differs, then asks the proxy ($3) to
# check its whole configuration; when it refuses, the earlier site is put back and the run
# fails. True when the site changed.
put_site() {
  local backup had=0
  backup=$(mktemp)
  if [ -f "$2" ]; then cp -p "$2" "$backup"; had=1; fi
  if ! "$1" | put "$2" 644 root:root; then rm -f "$backup"; return 1; fi
  if [ "$3" = caddy ] && ! grep -qs '^import /etc/caddy/conf.d/\*.caddy$' /etc/caddy/Caddyfile; then
    printf '\nimport /etc/caddy/conf.d/*.caddy\n' >>/etc/caddy/Caddyfile
  fi
  if ! "${3}_ok"; then
    if [ "$had" = 1 ]; then cp -p "$backup" "$2"; else rm -f "$2"; fi
    rm -f "$backup"
    echo "$3 refused the hub site, so the earlier one was put back; the lines above say why."
    exit 1
  fi
  rm -f "$backup"
}
reload_proxy() {
  if systemctl is-active --quiet "$1"; then systemctl reload "$1"; else systemctl start "$1"; fi
}
for proxy in caddy nginx; do
  site=$caddy_site
  if [ "$proxy" = nginx ]; then site=$nginx_site; fi
  if [ "$publish" = "$proxy" ]; then
    install -d -m 0755 "$(dirname "$site")"
    if put_site "render_$proxy" "$site" "$proxy"; then
      reload_proxy "$proxy"; changed=1
    elif [ "$proxy" = caddy ] && ! grep -qs '^import /etc/caddy/conf.d/\*.caddy$' /etc/caddy/Caddyfile; then
      printf '\nimport /etc/caddy/conf.d/*.caddy\n' >>/etc/caddy/Caddyfile
      caddy_ok; reload_proxy caddy; changed=1
    fi
  elif [ -e "$site" ]; then
    rm -f "$site"; changed=1
    if command -v "$proxy" >/dev/null && systemctl is-active --quiet "$proxy"; then
      "${proxy}_ok" && systemctl reload "$proxy"
    fi
  fi
done

# --- Is it up? --------------------------------------------------------------------------
listening=0
for _ in $(seq 1 30); do
  if [ -n "$(ss -Hltn "sport = :$port" 2>/dev/null)" ]; then listening=1; break; fi
  systemctl is-failed --quiet senvakara-agent && break
  sleep 1
done
if [ "$listening" = 0 ]; then
  echo "The agent did not listen on intake port $port within 30 seconds. Its last log lines:"
  journalctl -u senvakara-agent -n 20 --no-pager -q 2>/dev/null || true
  exit 1
fi
if [ "$loopback" = 1 ]; then
  answer=$(timeout 5 bash -c "exec 3<>/dev/tcp/$bind/$port; printf 'GET / HTTP/1.0\r\n\r\n' >&3; head -c 12 <&3" 2>/dev/null || true)
  if [[ $answer != "HTTP/1."?" 404" ]]; then
    echo "The intake listens on $upstream but did not answer an HTTP request."; exit 1
  fi
fi

# --- What is left to the operator ---------------------------------------------------------
if [ "$uptime" = 1 ] && [ -r /proc/sys/net/ipv4/ping_group_range ]; then
  read -r low high </proc/sys/net/ipv4/ping_group_range
  gid=$(getent group senvakara-agent | cut -d: -f3)
  if [[ $gid =~ ^[0-9]+$ ]] && { [ "$gid" -lt "$low" ] || [ "$gid" -gt "$high" ]; }; then
    echo "Ping checks will not run: the agent's group ($gid) is outside net.ipv4.ping_group_range ($low $high). Nothing was changed about it."
  fi
fi
case $publish in
  none)
    if [ "$loopback" = 1 ]; then
      echo "The intake answers on $upstream only. Publish it through your own proxy or tunnel, forwarding only /hb/ and /api/."
    else
      echo "The intake listens on $upstream for the trusted proxies ${list[*]} only. No firewall port was opened; allow those addresses to port $port yourself."
    fi
    ;;
  caddy) echo "Caddy publishes the intake paths at https://$domain/ (it gets the certificate itself)." ;;
  nginx)
    echo "nginx publishes the intake paths at https://$domain/."
    if command -v getsebool >/dev/null && [[ $(getsebool httpd_can_network_connect 2>/dev/null || true) == *off ]]; then
      echo "SELinux keeps nginx from reaching the hub: turn on the httpd_can_network_connect boolean (setsebool -P httpd_can_network_connect on). It was not changed."
    fi
    ;;
  cloudflared)
    echo "In the Cloudflare dashboard, add a public hostname to this tunnel with the path ^/(hb|api)/ and the service http://$upstream. The tunnel is managed there, so nothing was changed here."
    ;;
esac
if [ "$changed" = 0 ]; then
  echo "The hub was already set up; nothing changed."
else
  echo "The hub runs with $(render_hub | grep -o '"hub_[a-z]*"' | tr -d '"' | paste -sd ' ' -) and listens on $upstream."
fi
