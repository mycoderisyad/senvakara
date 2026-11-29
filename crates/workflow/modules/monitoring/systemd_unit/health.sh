# Read-only. Reports the unit's state as systemctl sees it, as the signed-in user.
export LC_ALL=C
unit=$SV_UNIT
prop() { systemctl show -p "$1" --value -- "$unit" 2>/dev/null || true; }
load=$(prop LoadState)
active=$(prop ActiveState)
sub=$(prop SubState)
case "$load" in
  "") echo "SV_HEALTH unknown systemctl gave no answer about $unit"; exit 0 ;;
  not-found) echo "SV_HEALTH stopped unit $unit is not installed"; exit 0 ;;
  masked) echo "SV_HEALTH stopped unit $unit is masked"; exit 0 ;;
esac
case "$active" in
  active) echo "SV_HEALTH running unit $unit is active ($sub)" ;;
  activating | reloading) echo "SV_HEALTH degraded unit $unit is $active ($sub)" ;;
  deactivating) echo "SV_HEALTH degraded unit $unit is stopping" ;;
  failed) echo "SV_HEALTH stopped unit $unit failed ($sub)" ;;
  inactive) echo "SV_HEALTH stopped unit $unit is not running" ;;
  *) echo "SV_HEALTH unknown unit $unit is ${active:-in no known state}" ;;
esac
exit 0
