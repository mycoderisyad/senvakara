# Read-only. Opens one TCP connection from the host and closes it; sends nothing.
export LC_ALL=C
rc=0
timeout "$SV_TIMEOUT" bash -c ': >"/dev/tcp/$1/$2"' sv-tcp "$SV_HOST" "$SV_PORT" 2>/dev/null || rc=$?
case "$rc" in
  0) echo "SV_HEALTH running port $SV_HOST:$SV_PORT accepts connections" ;;
  124) echo "SV_HEALTH stopped port $SV_HOST:$SV_PORT did not answer within $SV_TIMEOUT s" ;;
  *) echo "SV_HEALTH stopped port $SV_HOST:$SV_PORT refused the connection or cannot be reached" ;;
esac
exit 0
