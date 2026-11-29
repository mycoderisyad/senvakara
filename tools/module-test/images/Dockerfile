# A stand-in for a fresh Debian/Ubuntu VPS, booted with systemd as PID 1.
# Build once per system:
#   docker build --build-arg BASE=debian:12 -t senvakara-module-test:debian-12 tools/module-test/images
#
# Package choice (see README "The test image"): what every Debian 12/13 and
# Ubuntu 22.04/24.04 server image has and the app relies on, and nothing a
# module should install itself. curl, wget, gnupg and python3 are left out on
# purpose: Ubuntu cloud images ship them, but Debian's minimal and several
# provider images do not, so a module that needs one must install it.
ARG BASE=debian:12
FROM ${BASE}

ENV container=docker
# The Docker base images keep no apt lists, and a long-lived VPS has stale
# ones: either way a module must run apt-get update before it installs.
# The base images' policy-rc.d stops packages from starting their services,
# which no real server does, so it goes.
RUN export DEBIAN_FRONTEND=noninteractive \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
      systemd systemd-sysv dbus libpam-systemd \
      sudo openssh-server \
      ca-certificates tzdata \
      iproute2 procps kmod \
 && apt-get clean \
 && rm -rf /var/lib/apt/lists/* \
 && rm -f /usr/sbin/policy-rc.d \
 && systemctl mask getty@tty1.service console-getty.service systemd-firstboot.service

# systemd stops cleanly on this signal (`docker stop`).
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
