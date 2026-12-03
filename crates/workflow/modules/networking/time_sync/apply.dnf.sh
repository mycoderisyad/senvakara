# Set the time zone, then keep the clock in sync with chrony, the time service of Fedora and the
# RHEL family (the unit is chronyd there; systemd-timesyncd is left in charge when it already runs).
# Vendor docs: https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/9/html/configuring_basic_system_settings/configuring-time-synchronization_configuring-basic-system-settings
# (chronyd is the NTP implementation of the RHEL family; the Fedora unit name is the same,
# not verified in Fedora's own docs) and
# https://www.freedesktop.org/software/systemd/man/latest/timedatectl.html (time zone).
export LC_ALL=C
zone=$SV_TIMEZONE
if ! printf '%s' "$zone" | grep -qE '^[A-Za-z0-9_+-]+(/[A-Za-z0-9_+-]+)*$' || [ ! -f "/usr/share/zoneinfo/$zone" ]; then
  echo "$zone is not a time zone this host knows." >&2
  exit 2
fi
timedatectl set-timezone "$zone"

if systemctl is-active --quiet systemd-timesyncd; then
  echo "systemd-timesyncd runs and keeps the clock in sync; left as it is."
  exit 0
fi
if ! rpm -q chrony >/dev/null 2>&1; then
  dnf -y install chrony
fi
systemctl enable --now chronyd
timedatectl show -p Timezone -p NTP -p NTPSynchronized
