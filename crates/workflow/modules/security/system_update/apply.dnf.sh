# Refresh the package metadata, then install the updates with dnf (Fedora and the RHEL
# family). rpm keeps config files you changed and writes the new default beside them as
# .rpmnew. Vendor docs: https://dnf.readthedocs.io/en/latest/command_ref.html (dnf 4, RHEL
# family) and https://dnf5.readthedocs.io/en/latest/commands/upgrade.8.html (dnf5, Fedora 41+).
export LC_ALL=C

# `dnf upgrade` always installs the new dependencies an update needs (a new kernel package
# included), so there is no counterpart of apt's "hold back" mode.
if [ "${SV_FULL_UPGRADE:-1}" != 1 ]; then
  echo "dnf has no mode that holds back updates needing new packages; installing all updates."
fi

dnf -y --refresh upgrade

install -d -m 0755 /var/lib/senvakara
touch /var/lib/senvakara/dnf-updated

# needs-restarting -r exits 1 when a reboot is needed (dnf-utils / dnf5 plugins); it is only
# a hint, so a host without the tool says nothing.
if command -v needs-restarting >/dev/null 2>&1; then
  hint=$(needs-restarting -r 2>&1) && code=0 || code=$?
  if [ "$code" = 1 ] && printf '%s' "$hint" | grep -qi 'reboot'; then
    echo "The host asks for a reboot to finish these updates."
  fi
fi
