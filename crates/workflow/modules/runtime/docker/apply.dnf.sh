# Add Docker's dnf repository, check its signing key against the fingerprint Docker publishes,
# install Engine, Buildx and Compose, start the service. Vendor docs:
#   https://docs.docker.com/engine/install/fedora/ (Fedora 43 and later, repository "fedora")
#   https://docs.docker.com/engine/install/rhel/ (RHEL 9 and 10, repository "rhel")
# Docker documents RHEL and CentOS Stream only; Rocky Linux and AlmaLinux use the "rhel"
# repository here, which Docker does not document for them (not verified).
# The repository file is the [docker-ce-stable] section of the file that
# `dnf config-manager --add-repo https://download.docker.com/linux/<repo>/docker-ce.repo`
# writes, without that command, because its syntax differs between dnf 4 and dnf5.
export LC_ALL=C
. /etc/os-release
case "$ID" in
  fedora) repo=fedora ;;
  rhel | rocky | almalinux) repo=rhel ;;
  *) echo "Docker's dnf repository is set up for Fedora and RHEL-compatible systems, this host is $ID."; exit 2 ;;
esac
fpr=060A61C51B558A7F742B77AAC52FEB6B621E9F35
file=/etc/yum.repos.d/docker-ce.repo

render() {
  printf '%s\n' '[docker-ce-stable]' 'name=Docker CE Stable - $basearch'
  printf 'baseurl=https://download.docker.com/linux/%s/$releasever/$basearch/stable\n' "$repo"
  printf '%s\n' 'enabled=1' 'gpgcheck=1'
  printf 'gpgkey=https://download.docker.com/linux/%s/gpg\n' "$repo"
}

# Docker's page asks to remove these first. They are the distribution's own Docker, so they
# are never removed here: the choice is yours.
others=
for p in docker docker-client docker-client-latest docker-common docker-latest docker-latest-logrotate docker-logrotate docker-engine docker-selinux docker-engine-selinux; do
  rpm -q "$p" >/dev/null 2>&1 && others="$others $p"
done
if [ -n "$others" ]; then
  echo "Unofficial Docker packages are installed (${others# }); Docker's documentation says to remove them before installing Docker Engine. Nothing was changed." >&2
  exit 2
fi

if ! command -v curl >/dev/null 2>&1; then dnf -y install curl; fi
if ! command -v gpg >/dev/null 2>&1; then dnf -y install gnupg2; fi

# Trust the key only when it has the fingerprint on Docker's page.
tmp=$(mktemp)
curl -fsSL "https://download.docker.com/linux/$repo/gpg" -o "$tmp"
if ! gpg --show-keys --with-colons "$tmp" 2>/dev/null | grep -q "^fpr:::::::::$fpr:"; then
  rm -f "$tmp"
  echo "The downloaded Docker key does not have the expected fingerprint."
  exit 1
fi
rpmkeys --import "$tmp"
rm -f "$tmp"

tmp=$(mktemp)
render >"$tmp"
if [ "$(cat "$file" 2>/dev/null)" != "$(cat "$tmp")" ]; then
  install -m 0644 "$tmp" "$file"
fi
rm -f "$tmp"

# docker-ce only requires "iptables". When no iptables is installed, dnf may pick iptables-legacy
# (Fedora 44 did), which fails on kernels without the ip_tables module (dockerd: "Table does not
# exist"). iptables-nft is the one Docker and the rest of the distribution use, so ask for it.
if ! command -v iptables >/dev/null 2>&1; then dnf -y install iptables-nft; fi
dnf -y install docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin
if ! systemctl enable --now docker; then
  echo "The docker service did not start. Its log and the container runtime's:" >&2
  journalctl -u docker -u containerd --no-pager -n 40 >&2 || true
  exit 1
fi

if [ "${SV_ADD_USER:-0}" = 1 ] && [ -n "${SV_SESSION_USER:-}" ] && [ "$SV_SESSION_USER" != root ]; then
  usermod -aG docker "$SV_SESSION_USER"
  echo "Added $SV_SESSION_USER to the docker group; the change applies at the next sign-in."
fi
docker compose version
