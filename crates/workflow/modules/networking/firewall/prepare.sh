# Runs before the guard is armed (ADR-031, amended 2026-12-04): installs ufw
# when it is missing. Installing it adds no rule and does not turn it on
# (ENABLED=no in /etc/ufw/ufw.conf), so nothing here can cut access, and the
# slow apt run stays out of the safety window.
export DEBIAN_FRONTEND=noninteractive LC_ALL=C

if ! command -v ufw >/dev/null 2>&1; then
  apt-get -q -o DPkg::Lock::Timeout=300 update
  apt-get -y -q -o DPkg::Lock::Timeout=300 install ufw
fi
if ufw status | grep -q '^Status: active'; then
  echo "ufw is installed and already on."
else
  echo "ufw is installed and stays off until the guarded apply turns it on."
fi
