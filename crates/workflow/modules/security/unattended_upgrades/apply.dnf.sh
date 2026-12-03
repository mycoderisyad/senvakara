# Install dnf-automatic and switch it on: a daily timer that downloads and installs the
# security updates. Not the same as the Debian module: Debian upgrades what the
# distribution's own origins list allows; here upgrade_type is set to "security", so only
# updates with a security advisory are installed (a repository without advisory data
# installs nothing). Nothing reboots the host (reboot = never, dnf-automatic's default).
# Vendor docs: https://dnf.readthedocs.io/en/latest/automatic.html (dnf 4, RHEL family:
# package dnf-automatic, /etc/dnf/automatic.conf, dnf-automatic.timer) and
# https://dnf5.readthedocs.io/en/latest/dnf5_plugins/automatic.8.html (dnf5, Fedora 41+:
# package dnf5-plugin-automatic, drop-ins in /etc/dnf/automatic.conf.d/, dnf5-automatic.timer).
export LC_ALL=C

version=$(dnf --version 2>/dev/null || true)
case "${version%%$'\n'*}" in
  *dnf5*)
    pkg=dnf5-plugin-automatic
    timer=dnf5-automatic.timer
    conf=/etc/dnf/automatic.conf.d/90-senvakara.conf
    ;;
  *)
    pkg=dnf-automatic
    timer=dnf-automatic.timer
    conf=/etc/dnf/automatic.conf
    ;;
esac

if ! rpm -q "$pkg" >/dev/null 2>&1; then
  dnf -y install "$pkg"
fi

# Sets key = value inside [commands] of the text on stdin, adding the key (or the section)
# when it is missing, and leaves everything else as it is.
set_key() {
  awk -v key="$1" -v val="$2" '
    function flush() { if (insec && !done) { print key " = " val; done = 1 } }
    /^\[/ { flush(); insec = ($0 == "[commands]"); if (insec) seen = 1 }
    insec && $0 ~ ("^" key "[ \t]*=") { if (!done) { print key " = " val; done = 1 } next }
    { print }
    END { flush(); if (!seen) { print "[commands]"; print key " = " val } }
  '
}

tmp=$(mktemp)
if [ "$conf" = /etc/dnf/automatic.conf ]; then
  set_key upgrade_type security <"$conf" | set_key apply_updates yes >"$tmp"
else
  install -d -m 0755 /etc/dnf/automatic.conf.d
  printf '%s\n' \
    '# Written by Senvakara (automatic security updates node).' \
    '[commands]' \
    'upgrade_type = security' \
    'apply_updates = yes' >"$tmp"
fi
if ! cmp -s "$tmp" "$conf"; then
  install -m 0644 "$tmp" "$conf"
fi
rm -f "$tmp"

systemctl enable --now "$timer"
echo "Wrote $conf; $timer is enabled (security updates, installed automatically)."
