# Fedora / RHEL family. Runs before the guard is armed (ADR-031, amended
# 2026-12-04): installs firewalld when it is missing and leaves it stopped
# and disabled, as the host had it, so nothing here can cut access and the
# slow dnf run stays out of the safety window. apply.dnf.sh records that
# state for the rollback, then starts firewalld under the guard.
export LC_ALL=C

if ! command -v firewall-cmd >/dev/null 2>&1; then
  dnf -y -q install firewalld
  # The package may enable the unit on install (distribution presets).
  systemctl disable --now firewalld
  echo "firewalld is installed and stays off until the guarded apply turns it on."
else
  echo "firewalld is installed."
fi
