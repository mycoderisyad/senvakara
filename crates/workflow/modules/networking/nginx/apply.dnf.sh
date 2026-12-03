# Fedora and the RHEL family. RHEL, Rocky Linux and AlmaLinux get nginx.org's official dnf
# repository for the chosen channel (the vendor lists RHEL and its derivatives 8 to 10, not
# Fedora): https://nginx.org/en/linux_packages.html . Fedora is not on that page, so there the
# distribution's own nginx package is installed and the channel setting does not apply.
# Then optionally write a plain-HTTP reverse-proxy site, test the config and reload.
#
# SELinux stays enforcing and is not changed. Default policy lets nginx listen on 80 and 443
# only (other ports need `semanage port -a -t http_port_t -p tcp <port>`, from
# policycoreutils-python-utils) and forbids connecting out, which a proxy site needs
# (`setsebool -P httpd_can_network_connect on`); this script only says so. The firewall is
# the firewall node's business.
export LC_ALL=C
. /etc/os-release
channel="${SV_CHANNEL:-stable}"
domain="${SV_DOMAIN:-}"
upstream="${SV_UPSTREAM:-}"
file=/etc/yum.repos.d/nginx.repo
conf=/etc/nginx/conf.d/senvakara-proxy.conf
mapf=/etc/nginx/conf.d/senvakara-upgrade-map.conf
fpr=573BFD6B3D8FBC641079A6ABABF5BD827BD9BF62

case "$channel" in stable | mainline) ;; *) echo "The channel must be stable or mainline."; exit 2 ;; esac
case "$ID" in
  fedora) source=distro ;;
  rhel | rocky | almalinux) source=nginx.org ;;
  *) echo "nginx is installed on Fedora and RHEL-compatible systems only, this host is $ID."; exit 2 ;;
esac
if [ -n "$domain" ]; then
  if ! [[ "$upstream" =~ ^[A-Za-z0-9.-]+:[0-9]{1,5}$ ]]; then
    echo "The proxy target must look like 127.0.0.1:3001."; exit 2
  fi
  if ! [[ "$domain" =~ ^([A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?\.)+[A-Za-z]{2,63}$ ]]; then
    echo "The host name is not a valid name."; exit 2
  fi
fi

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

if [ "$source" = nginx.org ]; then
  if ! command -v curl >/dev/null 2>&1; then dnf -y install curl; fi
  if ! command -v gpg >/dev/null 2>&1; then dnf -y install gnupg2; fi
  # Trust the key only when it has the fingerprint on the vendor's page.
  tmp=$(mktemp)
  curl -fsSL https://nginx.org/keys/nginx_signing.key -o "$tmp"
  if ! gpg --show-keys --with-colons "$tmp" 2>/dev/null | grep -q "^fpr:::::::::$fpr:"; then
    rm -f "$tmp"
    echo "The downloaded nginx signing key does not have the expected fingerprint."
    exit 1
  fi
  rpmkeys --import "$tmp"
  tmp2=$(mktemp)
  render_repo >"$tmp2"
  if ! cmp -s "$tmp2" "$file"; then install -m 0644 "$tmp2" "$file"; fi
  rm -f "$tmp" "$tmp2"
elif [ "$channel" = mainline ]; then
  echo "Fedora's own nginx package is used; the channel setting does not apply."
fi

dnf -y install nginx

changed=0
if [ -n "$domain" ]; then
  tmp=$(mktemp)
  render_map >"$tmp"
  if ! cmp -s "$tmp" "$mapf"; then install -m 0644 "$tmp" "$mapf"; changed=1; fi
  render_site >"$tmp"
  if ! cmp -s "$tmp" "$conf"; then install -m 0644 "$tmp" "$conf"; changed=1; fi
  rm -f "$tmp"
elif [ -e "$conf" ] || [ -e "$mapf" ]; then
  rm -f "$conf" "$mapf"
  changed=1
fi

nginx -t
systemctl enable nginx
# Reload only after a change, so a second apply leaves nginx alone.
if ! systemctl is-active --quiet nginx; then
  systemctl start nginx
elif [ "$changed" = 1 ]; then
  systemctl reload nginx
fi

if [ -n "$domain" ] && command -v getsebool >/dev/null 2>&1 && [ "$(getenforce 2>/dev/null)" = Enforcing ]; then
  if ! getsebool httpd_can_network_connect 2>/dev/null | grep -q -- '--> on'; then
    echo "SELinux is enforcing and httpd_can_network_connect is off, so nginx may be refused when it connects to $upstream. Senvakara leaves SELinux as it is; if the site answers 502, run: setsebool -P httpd_can_network_connect on"
  fi
fi
systemctl is-active nginx
