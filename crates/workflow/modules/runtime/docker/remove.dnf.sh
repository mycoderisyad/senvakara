# Stop Docker, remove its packages and Docker's repository file. The signing key stays in
# rpm's key store. Images, containers and volumes are kept in /var/lib/docker and
# /var/lib/containerd.
export LC_ALL=C
systemctl disable --now docker.service docker.socket containerd.service 2>/dev/null || true
installed=()
for p in docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin docker-ce-rootless-extras; do
  if rpm -q "$p" >/dev/null 2>&1; then installed+=("$p"); fi
done
if [ ${#installed[@]} -gt 0 ]; then
  dnf -y remove "${installed[@]}"
fi
rm -f /etc/yum.repos.d/docker-ce.repo
echo "Docker is removed. Images, containers and volumes were left in /var/lib/docker and /var/lib/containerd."
