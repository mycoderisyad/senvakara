#!/bin/sh
# MON-SPIKE-03: prepare the throw-away Ubuntu 24.04 host (run as root).
# Installs Docker Engine + Compose plugin from Docker's apt repository
# (https://docs.docker.com/engine/install/ubuntu/), host nginx, fail2ban,
# a two-container Compose app, and the spike's system user.
# Never run this on a host you care about.
set -eu
export DEBIAN_FRONTEND=noninteractive
APT="apt-get -o DPkg::Lock::Timeout=600 -y -q"

$APT update
$APT install ca-certificates curl nginx fail2ban acl
install -m 0755 -d /etc/apt/keyrings
curl -fsSL https://download.docker.com/linux/ubuntu/gpg -o /etc/apt/keyrings/docker.asc
chmod a+r /etc/apt/keyrings/docker.asc
cat > /etc/apt/sources.list.d/docker.sources <<EOF
Types: deb
URIs: https://download.docker.com/linux/ubuntu
Suites: $(. /etc/os-release && echo "${UBUNTU_CODENAME:-$VERSION_CODENAME}")
Components: stable
Architectures: $(dpkg --print-architecture)
Signed-By: /etc/apt/keyrings/docker.asc
EOF
$APT update
$APT install docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin

# Small Compose app: one json-file logged container, one journald logged.
mkdir -p /opt/mon03app
cat > /opt/mon03app/compose.yaml <<'EOF'
name: mon03app
services:
  web:
    image: nginx:alpine
    ports: ["127.0.0.1:8081:80"]
    environment:
      SPIKE_FAKE_SECRET: "not-a-real-secret"
    mem_limit: 64m
    restart: unless-stopped
  cache:
    image: redis:alpine
    mem_limit: 64m
    restart: unless-stopped
    logging:
      driver: journald
EOF
docker compose -f /opt/mon03app/compose.yaml up -d

# fail2ban: the Ubuntu package enables the sshd jail through defaults-debian.conf.
systemctl enable --now fail2ban

# The agent's would-be account: system user, no shell, no home.
id mon03agent >/dev/null 2>&1 || useradd --system --shell /usr/sbin/nologin --no-create-home mon03agent
id mon03agent
