# Read-only. Up to date when Docker's dnf repository is set up, the engine packages are
# installed, the service runs and `docker compose` answers. See apply.dnf.sh for the
# vendor documentation.
export LC_ALL=C
. /etc/os-release
case "$ID" in
  fedora) repo=fedora ;;
  rhel | rocky | almalinux) repo=rhel ;;
  *) echo "Docker's dnf repository is set up for Fedora and RHEL-compatible systems, this host is $ID."; exit 2 ;;
esac
file=/etc/yum.repos.d/docker-ce.repo

render() {
  printf '%s\n' '[docker-ce-stable]' 'name=Docker CE Stable - $basearch'
  printf 'baseurl=https://download.docker.com/linux/%s/$releasever/$basearch/stable\n' "$repo"
  printf '%s\n' 'enabled=1' 'gpgcheck=1'
  printf 'gpgkey=https://download.docker.com/linux/%s/gpg\n' "$repo"
}

if [ "$(cat "$file" 2>/dev/null)" != "$(render)" ]; then
  echo "Docker's dnf repository is not set up as expected."
  exit 10
fi
for p in docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin; do
  if ! rpm -q "$p" >/dev/null 2>&1; then
    echo "The package $p is not installed."
    exit 10
  fi
done
if ! systemctl is-active --quiet docker; then
  echo "The docker service is not running."
  exit 10
fi
if ! docker compose version >/dev/null 2>&1; then
  echo "docker compose does not answer."
  exit 10
fi
if [ "${SV_ADD_USER:-0}" = 1 ] && [ -n "${SV_SESSION_USER:-}" ] && [ "$SV_SESSION_USER" != root ]; then
  if ! id -nG "$SV_SESSION_USER" 2>/dev/null | tr ' ' '\n' | grep -qx docker; then
    echo "$SV_SESSION_USER is not in the docker group yet."
    exit 10
  fi
fi
echo "Docker Engine runs and docker compose is available."
