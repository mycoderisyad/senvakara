# Read-only. One TLS handshake from the host, no client certificate, nothing sent after it.
export LC_ALL=C
if ! command -v openssl >/dev/null 2>&1; then
  echo "SV_HEALTH unknown openssl is not installed on the host, so the certificate cannot be read"
  exit 0
fi
host=$SV_HOST
port=$SV_PORT
name=${SV_SERVER_NAME:-$host}
target="$host:$port"
ip=0
[[ "$name" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] && ip=1
out=$(mktemp)
pem=$(mktemp)
trap 'rm -f "$out" "$pem"' EXIT
args=(s_client -connect "$target")
[ "$ip" -eq 1 ] || args+=(-servername "$name")
rc=0
timeout -k 1 10 openssl "${args[@]}" </dev/null >"$out" 2>&1 || rc=$?
sed -n '/-----BEGIN CERTIFICATE-----/,/-----END CERTIFICATE-----/{p;/-----END CERTIFICATE-----/q;}' "$out" >"$pem"
if ! grep -q 'END CERTIFICATE' "$pem"; then
  if [ "$rc" -eq 124 ] || [ "$rc" -eq 137 ]; then
    echo "SV_HEALTH unknown $target did not answer within 10 s"
    exit 0
  fi
  case "$(tr '[:upper:]' '[:lower:]' <"$out")" in
    *"connection refused"*) why="the connection was refused" ;;
    *"name or service not known"* | *"temporary failure in name resolution"* | *"no address associated"* | *"nodename nor servname"*) why="the name cannot be resolved" ;;
    *"no route to host"* | *"network is unreachable"*) why="the host cannot be reached" ;;
    *"wrong version number"* | *"packet length too long"* | *"record layer failure"* | *"http request"*) why="the port does not speak TLS" ;;
    *"connection reset"* | *"unexpected eof"*) why="the connection was closed during the handshake" ;;
    *alert*) why="the server refused the handshake" ;;
    *) why="no certificate was presented" ;;
  esac
  echo "SV_HEALTH unknown cannot read a certificate from $target: $why"
  exit 0
fi
end=$(openssl x509 -in "$pem" -noout -enddate 2>/dev/null | sed -n 's/^notAfter=//p' | head -n 1 || true)
if [ -z "$end" ]; then
  echo "SV_HEALTH unknown the certificate from $target could not be parsed"
  exit 0
fi
# Name check: -checkhost / -checkip print "... does match certificate" or "... does NOT match certificate".
if [ "$ip" -eq 1 ]; then
  verdict=$(openssl x509 -in "$pem" -noout -checkip "$name" 2>/dev/null || true)
else
  verdict=$(openssl x509 -in "$pem" -noout -checkhost "$name" 2>/dev/null || true)
fi
match=unknown
case "$verdict" in
  *"does NOT match"*) match=no ;;
  *"does match"*) match=yes ;;
esac
# The verdicts come from -checkend; date -d only turns the end date into a day count.
expired=0 soon=0
openssl x509 -in "$pem" -noout -checkend 0 >/dev/null 2>&1 || expired=1
openssl x509 -in "$pem" -noout -checkend $((SV_WARN_DAYS * 86400)) >/dev/null 2>&1 || soon=1
now=$(date +%s)
epoch=$(date -u -d "$end" +%s 2>/dev/null || true)
days="" day=$end
if [[ "$epoch" =~ ^[0-9]+$ ]]; then
  left=$((epoch - now))
  day=$(date -u -d "@$epoch" +%Y-%m-%d)
  if [ "$left" -ge 0 ]; then
    days=$((left / 86400))
  else
    days=$(((-left + 86399) / 86400))
  fi
fi
if [ "$expired" -eq 1 ]; then
  state=stopped
  if [ -z "$days" ]; then
    text="expired on $day"
  elif [ "$left" -gt -86400 ]; then
    text="expired less than a day ago ($day)"
  else
    text="expired $days days ago ($day)"
  fi
else
  state=running
  case "$days" in
    "") text="expires on $day" ;;
    1) text="expires in 1 day ($day)" ;;
    *) text="expires in $days days ($day)" ;;
  esac
  if [ "$soon" -eq 1 ]; then
    state=degraded
    text="$text, under the $SV_WARN_DAYS-day warning limit"
  fi
fi
if [ "$match" = no ]; then
  state=stopped
  echo "SV_HEALTH $state certificate of $target does not match the name $name; it $text"
else
  echo "SV_HEALTH $state certificate of $target $text"
fi
exit 0
