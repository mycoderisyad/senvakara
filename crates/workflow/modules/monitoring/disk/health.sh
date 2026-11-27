# Read-only. Compares the use of the file system holding the path with the limit.
export LC_ALL=C
line=$(df -P -- "$SV_PATH" 2>/dev/null | tail -n 1) || line=""
avail="" pct="" mount=""
read -r _ _ _ avail pct mount <<<"$line" || true
pct=${pct%\%}
case "$pct" in
  "" | *[!0-9]*) echo "SV_HEALTH unknown path $SV_PATH does not exist or cannot be read"; exit 0 ;;
esac
free=$(awk -v k="$avail" 'BEGIN { printf "%.1f GiB", k / 1048576 }')
if [ "$pct" -ge 100 ]; then
  echo "SV_HEALTH stopped file system $mount is full ($pct% used)"
elif [ "$pct" -ge "$SV_MAX_PERCENT" ]; then
  echo "SV_HEALTH degraded file system $mount is $pct% used, at or over the $SV_MAX_PERCENT% limit ($free free)"
else
  echo "SV_HEALTH running file system $mount is $pct% used ($free free)"
fi
exit 0
