# Add Tailscale's apt repository (key checked against its fingerprint), install tailscale
# and keep tailscaled running. Signed out with an auth key: `tailscale up` reads the key
# from a root-only temporary file (`--auth-key=file:`), so it never appears in argv.
# Signed out without a key: stop there and say how to sign in by hand. Signed in: bring
# the machine name, subnet routes and Tailscale SSH in line with `tailscale set`.
# Never sets an exit node, advertises nothing and adds no firewall rule of its own.
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
authkey="${SV_AUTH_KEY:-}"
name="${SV_HOSTNAME:-}"
routes=false; [ "${SV_ACCEPT_ROUTES:-0}" = 1 ] && routes=true
tsssh=false; [ "${SV_SSH:-0}" = 1 ] && tsssh=true
lock=(-o DPkg::Lock::Timeout=300)
fpr=2596A99EAAB33821893C0A79458CA832957F5868
key=/etc/apt/keyrings/tailscale.gpg
src=/etc/apt/sources.list.d/tailscale.sources
. /etc/os-release

case "$ID" in
  debian|ubuntu) ;;
  *) echo "Tailscale's repository is only set up for Debian and Ubuntu, this host is $ID."; exit 2 ;;
esac
if [ -n "$name" ] && ! [[ "$name" =~ ^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$ ]]; then
  echo "The machine name must be one label of letters, digits and dashes, such as web-1."; exit 2
fi
case "$authkey" in
  *[!!-~]*) echo "The auth key must be one word of visible characters."; exit 2 ;;
esac

# The settings tailscaled holds now, from `tailscale debug prefs` (JSON, one key per line).
prefs=""
pref() { sed -n -E "s/^[[:space:]]*\"$1\": \"?([^\",]*)\"?,?\$/\1/p" <<<"$prefs" | head -n 1; }
# Addresses of the open SSH sessions on the port Senvakara uses, one per line.
ssh_peers() {
  command -v ss >/dev/null 2>&1 || return 0
  ss -Htn state established "( sport = :${SV_SESSION_PORT:-22} )" 2>/dev/null |
    awk '{ print $(NF) }' | sed -E 's/^\[(.*)\]:[0-9]+$/\1/; s/^([0-9.]+):[0-9]+$/\1/; s/^::ffff://'
}
in_cgnat() {
  local a b
  [[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] || return 1
  IFS=. read -r a b _ <<<"$1"
  [ "$a" = 100 ] && [ "$b" -ge 64 ] && [ "$b" -le 127 ]
}
over_tailscale() {
  local p
  for p in $(ssh_peers); do
    if in_cgnat "$p" || [[ "$p" == fd7a:115c:a1e0:* ]]; then return 0; fi
  done
  return 1
}

# tailscaled drops 100.64.0.0/10 traffic that does not arrive on tailscale0. Before this
# machine is signed in, a session from that range is not Tailscale and would be cut.
if command -v tailscale >/dev/null 2>&1; then prefs=$(tailscale debug prefs 2>/dev/null || true); fi
if [ "$(pref LoggedOut)" != false ]; then
  for p in $(ssh_peers); do
    if in_cgnat "$p"; then
      echo "An SSH session to this host comes from $p, inside 100.64.0.0/10, which Tailscale drops on other interfaces; connect over another address first."
      exit 2
    fi
  done
fi

apt-get -q "${lock[@]}" update
apt-get -y -q "${lock[@]}" install ca-certificates curl gpg

install -m 0755 -d /etc/apt/keyrings
if [ ! -s "$key" ]; then
  tmp=$(mktemp)
  curl -fsSL "https://pkgs.tailscale.com/stable/$ID/$VERSION_CODENAME.noarmor.gpg" -o "$tmp"
  fprs=$(gpg --show-keys --with-colons "$tmp" 2>/dev/null || true)
  if ! grep -q "^fpr:::::::::$fpr:" <<<"$fprs"; then
    rm -f "$tmp"
    echo "The downloaded Tailscale key does not have the expected fingerprint."
    exit 1
  fi
  install -m 0644 "$tmp" "$key"
  rm -f "$tmp"
fi

tmp=$(mktemp)
{
  echo "Types: deb"
  echo "URIs: https://pkgs.tailscale.com/stable/$ID"
  echo "Suites: $VERSION_CODENAME"
  echo "Components: main"
  echo "Signed-By: $key"
} >"$tmp"
if [ "$(cat "$src" 2>/dev/null)" != "$(cat "$tmp")" ]; then
  install -m 0644 "$tmp" "$src"
fi
rm -f "$tmp"

# The one-line tailscale.list from Tailscale's own instructions lists the same repository.
legacy=/etc/apt/sources.list.d/tailscale.list
if [ -f "$legacy" ]; then
  lines=$(grep -vE '^[[:space:]]*(#|$)' "$legacy" || true)
  others=$(printf '%s\n' "$lines" | grep -v 'pkgs\.tailscale\.com' | grep -c . || true)
  if [ "$others" = 0 ]; then
    mv -f "$legacy" "$legacy.senvakara-replaced"
    echo "Moved the older $legacy (same repository) to $legacy.senvakara-replaced; $src replaces it."
  else
    echo "$legacy also lists other repositories, so it was left as it is."
  fi
fi

apt-get -q "${lock[@]}" update
apt-get -y -q "${lock[@]}" install tailscale
systemctl enable --now tailscaled

prefs=""
for _ in $(seq 1 15); do
  prefs=$(tailscale debug prefs 2>/dev/null || true)
  [ -n "$(pref LoggedOut)" ] && break
  sleep 1
done
if [ -z "$(pref LoggedOut)" ]; then
  echo "tailscaled does not answer, so the settings could not be read."; exit 1
fi
cur_name=$(pref Hostname)
cur_routes=$(pref RouteAll)
cur_ssh=$(pref RunSSH)

# Turning Tailscale SSH on or off cuts sessions that run over Tailscale. sudo drops
# SSH_CLIENT, so `tailscale` cannot see that for itself here.
if [ "$(pref LoggedOut)" = false ] && [ "$cur_ssh" != "$tsssh" ] && over_tailscale; then
  echo "An SSH session runs over Tailscale, and switching Tailscale SSH would cut it; change it from a connection that does not use Tailscale."
  exit 2
fi

# What the guard's rollback.sh restores if Senvakara cannot sign in again.
if [ -n "${SV_GUARD_DIR:-}" ]; then
  install -d -m 0700 "$SV_GUARD_DIR"
  if [ "$(pref LoggedOut)" = false ]; then echo signed-in >"$SV_GUARD_DIR/was"; else echo signed-out >"$SV_GUARD_DIR/was"; fi
  printf '%s\n' "$cur_name" >"$SV_GUARD_DIR/hostname"
  printf '%s\n' "$cur_routes" >"$SV_GUARD_DIR/routes"
  printf '%s\n' "$cur_ssh" >"$SV_GUARD_DIR/ssh"
fi

flags=(--hostname="$name" --accept-routes="$routes" --ssh="$tsssh")
if [ "$(pref LoggedOut)" != false ]; then
  if [ -z "$authkey" ]; then
    echo "Tailscale is installed, but this machine is not signed in."
    echo "Sign in by running this on the host and opening the link it prints: sudo tailscale up ${flags[*]}"
    exit 0
  fi
  keyfile=$(umask 077; mktemp)
  trap 'rm -f "$keyfile"' EXIT
  # printf is a builtin: the key reaches the 0600 file without passing through argv.
  printf '%s' "$authkey" >"$keyfile"
  if ! tailscale up --auth-key="file:$keyfile" "${flags[@]}" --timeout=120s; then
    echo "tailscale up did not sign this machine in; check that the auth key is valid and not used up."
    exit 1
  fi
  rm -f "$keyfile"
elif [ "$cur_name" != "$name" ] || [ "$cur_routes" != "$routes" ] || [ "$cur_ssh" != "$tsssh" ]; then
  tailscale set "${flags[@]}"
fi

if [ "$(tailscale debug prefs 2>/dev/null | sed -n -E 's/^[[:space:]]*"WantRunning": ([a-z]+),?$/\1/p')" = false ]; then
  echo "This machine is signed in but was switched off with tailscale down; it stays off until you run sudo tailscale up."
  exit 0
fi
echo "Tailscale runs and this machine is signed in with the address $(tailscale ip -4 2>/dev/null | head -n 1)."
