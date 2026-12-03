# Runs before the guard is armed (ADR-031, amended 2026-12-04): adds Tailscale's apt
# repository (key checked against its fingerprint), installs tailscale and keeps tailscaled
# running. It signs nothing in and changes no Tailscale setting, so the slow apt runs stay out
# of the safety window; apply.sh makes the guarded change (sign-in, name, routes, SSH).
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
name="${SV_HOSTNAME:-}"
authkey="${SV_AUTH_KEY:-}"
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
echo "Tailscale is installed and tailscaled runs."
