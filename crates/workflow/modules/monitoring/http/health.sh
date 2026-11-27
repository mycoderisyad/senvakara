# Read-only. One request to the address from the host, no credentials, no redirects.
export LC_ALL=C
url=$SV_URL
body=$(mktemp)
err=$(mktemp)
trap 'rm -f "$body" "$err"' EXIT
code=000
if command -v curl >/dev/null 2>&1; then
  code=$(curl -sS -o "$body" -w '%{http_code}' --max-time "$SV_TIMEOUT" \
    --proto '=http,https' --max-filesize 1048576 "$url" 2>"$err") || true
elif command -v wget >/dev/null 2>&1; then
  wget -S -O "$body" -T "$SV_TIMEOUT" -t 1 --max-redirect=0 --content-on-error \
    "$url" 2>"$err" || true
  code=$(awk '$1 ~ /^HTTP\// { c = $2 } END { print c }' "$err")
else
  echo "SV_HEALTH unknown neither curl nor wget is installed on the host"
  exit 0
fi
case "$code" in
  [1-5][0-9][0-9]) ;;
  *)
    why=$(grep -iE 'curl:|failed|error|unable|timed out' "$err" | tail -n 1 | tr -s ' ' || true)
    echo "SV_HEALTH stopped no answer from $url: ${why:-no response}"
    exit 0
    ;;
esac
if [ "$code" != "$SV_EXPECT_STATUS" ]; then
  echo "SV_HEALTH degraded address $url answered $code, expected $SV_EXPECT_STATUS"
elif [ -n "${SV_CONTAINS:-}" ] && ! grep -qF -- "$SV_CONTAINS" "$body"; then
  echo "SV_HEALTH degraded address $url answered $code but without the expected text"
else
  echo "SV_HEALTH running address $url answered $code"
fi
exit 0
