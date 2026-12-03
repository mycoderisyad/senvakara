# Read-only. Reports whether the PGDG cluster of the chosen major (unit postgresql-<major>)
# is active and answers on TCP 5432.
w=${SV_HEALTH_WAIT:-0}
unit="postgresql-${SV_MAJOR:-}"
if ! systemctl cat "$unit" >/dev/null 2>&1; then
  echo "SV_HEALTH absent $unit is not installed"
  exit 0
fi
tcp=0
while :; do
  state=$(systemctl is-active "$unit" 2>/dev/null || true)
  tcp=0
  if [ "$state" = active ] && timeout 2 bash -c ': >/dev/tcp/127.0.0.1/5432' 2>/dev/null; then tcp=1; break; fi
  [ "$state" != failed ] || break
  [ "$SECONDS" -lt "$w" ] || break
  sleep 2
done
if [ "$tcp" = 1 ]; then
  echo "SV_HEALTH running PostgreSQL answers on port 5432"
elif [ "$state" = active ]; then
  echo "SV_HEALTH degraded PostgreSQL is active but port 5432 does not answer"
elif [ "$state" = failed ]; then
  echo "SV_HEALTH failed $unit has failed"
elif [ "$state" = activating ]; then
  echo "SV_HEALTH degraded PostgreSQL is still starting"
else
  echo "SV_HEALTH stopped $unit is not running"
fi
exit 0
