# Read-only. Reads /proc/meminfo once; memory in use is MemTotal minus MemAvailable.
export LC_ALL=C
total="" avail="" free="" buffers="" cached="" swap_total="" swap_free=""
while read -r key val _; do
  case "$key" in
    MemTotal:) total=$val ;;
    MemAvailable:) avail=$val ;;
    MemFree:) free=$val ;;
    Buffers:) buffers=$val ;;
    Cached:) cached=$val ;;
    SwapTotal:) swap_total=$val ;;
    SwapFree:) swap_free=$val ;;
  esac
done </proc/meminfo 2>/dev/null || true
# Kernels before 3.14 have no MemAvailable: free plus buffers plus cache is the closest figure.
if [ -z "$avail" ] && [ -n "$free" ]; then
  avail=$((free + ${buffers:-0} + ${cached:-0}))
fi
for v in "$total" "$avail"; do
  case "$v" in
    "" | *[!0-9]*) echo "SV_HEALTH unknown /proc/meminfo cannot be read or has no memory figures"; exit 0 ;;
  esac
done
if [ "$total" -eq 0 ]; then
  echo "SV_HEALTH unknown /proc/meminfo reports no memory"
  exit 0
fi
[ "$avail" -le "$total" ] || avail=$total
used=$((total - avail))
pct=$(((used * 100 + total / 2) / total))
# kB to GiB with one decimal, rounded.
gib() { local t=$((($1 * 10 + 524288) / 1048576)); printf '%d.%d' $((t / 10)) $((t % 10)); }
swap_text="no swap"
swap_pct=0
case "$swap_total" in
  "" | 0 | *[!0-9]*) ;;
  *)
    case "$swap_free" in "" | *[!0-9]*) swap_free=$swap_total ;; esac
    swap_pct=$((((swap_total - swap_free) * 100 + swap_total / 2) / swap_total))
    swap_text="swap $swap_pct %"
    ;;
esac
text="memory $pct % used ($(gib "$used") of $(gib "$total") GiB), $swap_text"
if [ "$pct" -ge "$SV_STOP_PERCENT" ]; then
  echo "SV_HEALTH stopped $text, at or over the $SV_STOP_PERCENT % stop limit"
elif [ "$pct" -ge "$SV_WARN_PERCENT" ]; then
  echo "SV_HEALTH degraded $text, at or over the $SV_WARN_PERCENT % warning limit"
elif [ "$SV_SWAP_WARN_PERCENT" -gt 0 ] && [ "$swap_text" != "no swap" ] && [ "$swap_pct" -ge "$SV_SWAP_WARN_PERCENT" ]; then
  echo "SV_HEALTH degraded $text, swap at or over the $SV_SWAP_WARN_PERCENT % warning limit"
else
  echo "SV_HEALTH running $text"
fi
exit 0
