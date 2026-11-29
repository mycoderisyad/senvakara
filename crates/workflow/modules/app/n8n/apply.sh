# Write the n8n compose file and settings, then start (or update) its container.
export LC_ALL=C
dir=/opt/senvakara/apps/n8n
q() { printf "'%s'" "$1"; }
if ! docker compose version >/dev/null 2>&1; then
  echo "Docker Engine with the compose plugin is not installed: add the Docker Engine node first."
  exit 2
fi
key=${SV_ENCRYPTION_KEY:-}
tz=${SV_TIMEZONE:-UTC}
url=${SV_PUBLIC_URL:-}
if [ "${#key}" -lt 16 ]; then
  echo "The encryption key needs at least 16 characters."
  exit 1
fi
case "$key" in *"'"*|*$'\n'*) echo "The encryption key must be one line without a single quote."; exit 1;; esac
if ! [[ "$tz" =~ ^[A-Za-z0-9_+/-]{1,64}$ ]] || [[ "$tz" == *..* ]]; then
  echo "The time zone must be a tz database name such as Europe/Berlin."
  exit 1
fi
proto=http host=localhost hops=0
if [ -n "$url" ]; then
  re='^(https?)://([A-Za-z0-9.-]+)(:[0-9]{1,5})?(/[A-Za-z0-9._~/-]*)?$'
  if ! [[ "$url" =~ $re ]]; then
    echo "The public address must be an http or https address such as https://n8n.example.com/."
    exit 1
  fi
  proto=${BASH_REMATCH[1]}
  host=${BASH_REMATCH[2]}
  uport=${BASH_REMATCH[3]#:}
  path=${BASH_REMATCH[4]:-/}
  if [ -n "$uport" ] && { [ "$((10#$uport))" -lt 1 ] || [ "$((10#$uport))" -gt 65535 ]; }; then
    echo "The public address has a port outside 1 to 65535."
    exit 1
  fi
  [[ "$path" == */ ]] || path="$path/"
  url="$proto://$host${uport:+:$uport}$path"
  hops=1
else
  url="http://localhost:$SV_PORT/"
fi
render_env() {
  echo "# Written by Senvakara (n8n node). Change it there."
  echo "BIND=$SV_BIND"
  echo "PORT=$SV_PORT"
  echo "TIMEZONE=$tz"
  echo "ENCRYPTION_KEY=$(q "$key")"
  echo "PUBLIC_URL=$url"
  echo "PUBLIC_PROTOCOL=$proto"
  echo "PUBLIC_HOST=$host"
  echo "PROXY_HOPS=$hops"
}
install -d -m 0755 /opt/senvakara/apps "$dir"
install -m 0644 "$SV_MODULE_DIR/compose.yml" "$dir/compose.yml"
umask 077
tmp=$(mktemp "$dir/.env.XXXXXX")
render_env >"$tmp"
install -m 0600 "$tmp" "$dir/.env"
rm -f "$tmp"
docker compose -f "$dir/compose.yml" --env-file "$dir/.env" up -d --pull missing
echo "n8n is started from $dir."
