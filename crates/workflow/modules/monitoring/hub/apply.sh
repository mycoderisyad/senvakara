# Runs the hub as its own service (ADR-057): the senvakara-hub user, the hub file, the units
# senvakara-hub.socket and senvakara-hub.service with a drop-in that opens only the network
# the hub needs, and (when chosen) a proxy site that publishes the intake paths only. Moves a
# hub that ran inside the agent (installs from before ADR-057) out of it, with its data. Every
# refusal comes before the first change. The hub checks the settings itself (check-hub) before
# they are written. Opens no firewall port and downloads nothing. Writes only what differs, so
# a second run changes nothing.
export LC_ALL=C
if [ -z "${SV_MODULE_DIR:-}" ] || [ ! -f "$SV_MODULE_DIR/settings.bash" ]; then
  echo "The module file settings.bash was not uploaded. Nothing was changed."
  exit 2
fi
# shellcheck source=settings.bash
. "$SV_MODULE_DIR/settings.bash"
require_agent
require_proxy
require_one_store
nologin=
for n in /usr/sbin/nologin /sbin/nologin /usr/bin/nologin; do
  if [ -x "$n" ]; then nologin=$n; break; fi
done
[ -n "$nologin" ] || refuse "nologin was not found, so no service account can be made. Nothing was changed."

changed=0
restart=0
reload=0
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
# Takes the hub's proxy sites down. Called before the intake port is freed or while another
# program may hold it: a site left up would hand public intake traffic (DSN keys, upload and
# heartbeat tokens) to whoever binds the port.
sites_down() {
  local proxy site
  for proxy in caddy nginx; do
    site=$caddy_site
    if [ "$proxy" = nginx ]; then site=$nginx_site; fi
    [ -e "$site" ] || continue
    rm -f "$site"
    if systemctl is-active --quiet "$proxy"; then
      systemctl reload "$proxy" || echo "$proxy did not reload; its own check says why."
    fi
  done
}

# --- Out of the agent (installs from before ADR-057) -------------------------------------
if [ -e "$old_dropin" ]; then
  sites_down
  rm -f "$old_dropin"
  rmdir "$(dirname "$old_dropin")" 2>/dev/null || true
  systemctl daemon-reload
  systemctl restart senvakara-agent
  changed=1
  echo "The hub no longer runs inside the agent; it moves to its own service senvakara-hub."
fi

# --- The hub's account and data ------------------------------------------------------------
if ! getent group senvakara-hub >/dev/null; then
  groupadd --system senvakara-hub; changed=1
fi
if ! getent passwd senvakara-hub >/dev/null; then
  useradd --system --gid senvakara-hub --no-create-home --home-dir "$hub_data" \
    --shell "$nologin" --comment "Senvakara monitoring hub" senvakara-hub
  changed=1
fi
if [ "$(stat -c '%a %U %G' "$hub_data" 2>/dev/null || true)" != "700 senvakara-hub senvakara-hub" ]; then
  install -d -o senvakara-hub -g senvakara-hub -m 0700 "$hub_data"
  # Data kept from an earlier install belongs to root or to the old account's uid.
  chown -R senvakara-hub:senvakara-hub "$hub_data"
  changed=1
fi
# The database the hub kept in the agent's folder. The -wal and -shm files go first and
# hub.db last, so a run cut short is finished by the next one (require_one_store looks at
# hub.db only). Nothing has it open: the agent no longer runs a hub, and the hub is stopped.
if [ -e "$old_data/hub.db" ]; then
  systemctl stop senvakara-hub.service 2>/dev/null || true
  for f in hub.db-wal hub.db-shm hub.db; do
    if [ -e "$old_data/$f" ]; then mv -f "$old_data/$f" "$hub_data/$f"; fi
  done
  chown senvakara-hub:senvakara-hub "$hub_data"/hub.db*
  chmod 0600 "$hub_data"/hub.db*
  restart=1; changed=1
  echo "The hub's data moved from $old_data to $hub_data."
fi

# --- Settings and units ---------------------------------------------------------------------
if render_hub | put "$hub_conf" 640 root:senvakara-hub; then restart=1; changed=1; fi
socket_changed=0
put_unit() { # module file, installed name
  if same_file "$SV_MODULE_DIR/$1" "$units/$2"; then return 1; fi
  install -m 0644 -o root -g root "$SV_MODULE_DIR/$1" "$units/$2"
  reload=1; changed=1
  return 0
}
if put_unit hub.socket senvakara-hub.socket; then socket_changed=1; fi
if put_unit hub.service senvakara-hub.service; then restart=1; fi
install -d -m 0755 "$net_dir"
if render_network | put "$net_dropin" 644 root:root; then reload=1; restart=1; changed=1; fi
if [ "$reload" = 1 ]; then systemctl daemon-reload; fi

# --- Start ------------------------------------------------------------------------------------
if ! systemctl is-enabled --quiet senvakara-hub.socket || ! systemctl is-enabled --quiet senvakara-hub.service; then
  systemctl enable --quiet senvakara-hub.socket senvakara-hub.service; changed=1
fi
# A socket unit is not restarted under the service that holds its listening socket.
if [ "$socket_changed" = 1 ]; then
  systemctl stop senvakara-hub.service senvakara-hub.socket
  restart=1
fi
if ! systemctl is-active --quiet senvakara-hub.socket; then
  systemctl start senvakara-hub.socket; changed=1
fi
if [ "$restart" = 1 ] || ! systemctl is-active --quiet senvakara-hub.service; then
  systemctl restart senvakara-hub.service; changed=1
fi

# --- Is it up? ----------------------------------------------------------------------------
# The hub itself must hold the intake port before a proxy site points at it.
listening=0
for _ in $(seq 1 30); do
  pid=$(systemctl show -p MainPID --value senvakara-hub.service 2>/dev/null || true)
  if [[ $pid =~ ^[1-9][0-9]*$ ]] && [[ $(ss -Hltnp "sport = :$port" 2>/dev/null) == *"pid=$pid,"* ]]; then
    listening=1; break
  fi
  systemctl is-failed --quiet senvakara-hub.service && break
  sleep 1
done
if [ "$listening" = 0 ]; then
  sites_down
  if [ -n "$(ss -Hltn "sport = :$port" 2>/dev/null)" ]; then
    echo "Another program holds intake port $port, so the hub cannot listen there."
  fi
  echo "The hub did not listen on intake port $port within 30 seconds, so its proxy sites are down. Its last log lines:"
  journalctl -u senvakara-hub -n 20 --no-pager -q 2>/dev/null || true
  exit 1
fi
if [ "$loopback" = 1 ]; then
  answer=$(timeout 5 bash -c "exec 3<>/dev/tcp/$bind/$port; printf 'GET / HTTP/1.0\r\n\r\n' >&3; head -c 12 <&3" 2>/dev/null || true)
  if [[ $answer != "HTTP/1."?" 404" ]]; then
    echo "The intake listens on $upstream but did not answer an HTTP request."; exit 1
  fi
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

# --- What is left to the operator ---------------------------------------------------------
if [ "$uptime" = 1 ] && [ -r /proc/sys/net/ipv4/ping_group_range ]; then
  read -r low high </proc/sys/net/ipv4/ping_group_range
  gid=$(getent group senvakara-hub | cut -d: -f3)
  if [[ $gid =~ ^[0-9]+$ ]] && { [ "$gid" -lt "$low" ] || [ "$gid" -gt "$high" ]; }; then
    echo "Ping checks will not run: the hub's group ($gid) is outside net.ipv4.ping_group_range ($low $high). Nothing was changed about it."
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
  echo "The hub runs as senvakara-hub with $(render_hub | grep -o '"hub_[a-z]*"' | tr -d '"' | paste -sd ' ' -) and listens on $upstream."
fi
