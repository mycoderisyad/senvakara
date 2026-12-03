# Read-only. Up to date when nginx runs (from nginx.org's repository on the chosen channel on
# RHEL, Rocky and AlmaLinux; Fedora's own package on Fedora) and the Senvakara proxy site
# matches the settings (or is absent without a host name). See apply.dnf.sh for the vendor
# documentation and the SELinux notes.
export LC_ALL=C
. /etc/os-release
channel="${SV_CHANNEL:-stable}"
domain="${SV_DOMAIN:-}"
upstream="${SV_UPSTREAM:-}"
file=/etc/yum.repos.d/nginx.repo
conf=/etc/nginx/conf.d/senvakara-proxy.conf
mapf=/etc/nginx/conf.d/senvakara-upgrade-map.conf

case "$ID" in
  fedora) source=distro ;;
  rhel | rocky | almalinux) source=nginx.org ;;
  *) echo "nginx is installed on Fedora and RHEL-compatible systems only, this host is $ID."; exit 2 ;;
esac

render_repo() {
  local stable=1 mainline=0
  [ "$channel" = mainline ] && { stable=0; mainline=1; }
  printf '%s\n' '[nginx-stable]' 'name=nginx stable repo'
  printf '%s\n' 'baseurl=https://nginx.org/packages/centos/$releasever/$basearch/'
  printf 'gpgcheck=1\nenabled=%s\n' "$stable"
  printf '%s\n' 'gpgkey=https://nginx.org/keys/nginx_signing.key' 'module_hotfixes=true' ""
  printf '%s\n' '[nginx-mainline]' 'name=nginx mainline repo'
  printf '%s\n' 'baseurl=https://nginx.org/packages/mainline/centos/$releasever/$basearch/'
  printf 'gpgcheck=1\nenabled=%s\n' "$mainline"
  printf '%s\n' 'gpgkey=https://nginx.org/keys/nginx_signing.key' 'module_hotfixes=true'
}
render_site() {
  printf '# Written by Senvakara (nginx node). Change it there.\n'
  printf 'server {\n\tlisten 80;\n\tserver_name %s;\n\tlocation / {\n' "$domain"
  printf '\t\tproxy_pass http://%s;\n' "$upstream"
  printf '\t\tproxy_set_header Host $host;\n\t\tproxy_set_header X-Real-IP $remote_addr;\n'
  printf '\t\tproxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;\n'
  printf '\t\tproxy_set_header X-Forwarded-Proto $scheme;\n\t\tproxy_http_version 1.1;\n'
  printf '\t\tproxy_set_header Upgrade $http_upgrade;\n\t\tproxy_set_header Connection $connection_upgrade;\n'
  printf '\t}\n}\n'
}
render_map() {
  printf '# Written by Senvakara (nginx node). Change it there.\n'
  printf 'map $http_upgrade $connection_upgrade {\n\tdefault upgrade;\n\t"" close;\n}\n'
}

if ! rpm -q nginx >/dev/null 2>&1; then
  echo "nginx is not installed."; exit 10
fi
if [ "$source" = nginx.org ] && [ "$(cat "$file" 2>/dev/null)" != "$(render_repo)" ]; then
  echo "The nginx.org dnf repository is not set up for the $channel channel."; exit 10
fi
if ! systemctl is-active --quiet nginx; then
  echo "nginx is not running."; exit 10
fi
if [ -n "$domain" ]; then
  if ! [[ "$upstream" =~ ^[A-Za-z0-9.-]+:[0-9]{1,5}$ ]]; then
    echo "The proxy target must look like 127.0.0.1:3001."; exit 2
  fi
  if [ "$(cat "$conf" 2>/dev/null)" != "$(render_site)" ] || [ "$(cat "$mapf" 2>/dev/null)" != "$(render_map)" ]; then
    echo "The proxy site for $domain is not written yet."; exit 10
  fi
elif [ -e "$conf" ] || [ -e "$mapf" ]; then
  echo "A Senvakara proxy site exists but no host name is set."; exit 10
fi
echo "nginx is installed and running."
