# Read-only. Up to date when dnf-automatic (dnf5-plugin-automatic with dnf5) is installed,
# its settings ask for security updates to be installed, and its daily timer is enabled.
# See apply.dnf.sh for the vendor documentation.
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
  echo "$pkg is not installed."
  exit 10
fi

# The value of a key in [commands] of the file; empty when it is not set.
get_key() {
  awk -v key="$1" '
    /^\[/ { insec = ($0 == "[commands]") }
    insec && $0 ~ ("^" key "[ \t]*=") { v = $0; sub(/^[^=]*=[ \t]*/, "", v); sub(/[ \t]+$/, "", v) }
    END { print v }
  ' "$conf" 2>/dev/null
}
upgrade_type=$(get_key upgrade_type)
apply_updates=$(get_key apply_updates)
echo "SV_FACT upgrade_type=${upgrade_type:-unset}"
echo "SV_FACT apply_updates=${apply_updates:-unset}"
if [ "$upgrade_type" != security ] || [ "$apply_updates" != yes ]; then
  echo "$conf does not ask for security updates to be installed."
  exit 10
fi

if ! systemctl is-enabled --quiet "$timer" 2>/dev/null; then
  echo "$timer is not enabled."
  exit 10
fi
echo "Automatic security updates are on ($timer)."
