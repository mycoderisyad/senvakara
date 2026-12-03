# Read-only. Up to date when the package metadata was refreshed by this module within the
# last hour and dnf finds nothing to install in that cached metadata. Refreshing the
# metadata writes to /var/cache/dnf, so that is left to apply.dnf.sh.
# `check-update` (dnf 4) and `check-upgrade` (dnf5) exit 100 when updates are available,
# 0 when not: https://dnf.readthedocs.io/en/latest/command_ref.html and
# https://dnf5.readthedocs.io/en/latest/commands/check-upgrade.8.html
export LC_ALL=C
stamp=/var/lib/senvakara/dnf-updated

if [ -z "$(find "$stamp" -mmin -60 2>/dev/null)" ]; then
  echo "The package metadata was not refreshed in the last hour."
  exit 10
fi

version=$(dnf --version 2>/dev/null || true)
case "${version%%$'\n'*}" in
  *dnf5*) cmd=(dnf --quiet --cacheonly check-upgrade) ;;
  *) cmd=(dnf --quiet --cacheonly check-update) ;;
esac
code=0
list=$("${cmd[@]}" 2>/dev/null) || code=$?
case "$code" in
  0)
    echo "SV_FACT pending_updates=0"
    echo "No updates pending."
    ;;
  100)
    pending=$(printf '%s\n' "$list" | awk '$3 != "" && $2 ~ /^[0-9]/ {n++} END {print n + 0}')
    echo "SV_FACT pending_updates=$pending"
    echo "Updates can be installed."
    exit 10
    ;;
  *)
    echo "dnf could not read the cached list of updates (status $code)."
    exit 10
    ;;
esac
