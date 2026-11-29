# Read-only. Up to date when Tailscale's repository is set up, tailscale is installed,
# tailscaled runs and, once the machine is signed in, its name, subnet routes and
# Tailscale SSH match the settings. Without an auth key a signed-out machine counts as
# done: signing in is then left to the user. Never prints the key.
export LC_ALL=C
authkey="${SV_AUTH_KEY:-}"
name="${SV_HOSTNAME:-}"
routes=false; [ "${SV_ACCEPT_ROUTES:-0}" = 1 ] && routes=true
tsssh=false; [ "${SV_SSH:-0}" = 1 ] && tsssh=true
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

render() {
  echo "Types: deb"
  echo "URIs: https://pkgs.tailscale.com/stable/$ID"
  echo "Suites: $VERSION_CODENAME"
  echo "Components: main"
  echo "Signed-By: $key"
}
if [ ! -s "$key" ]; then
  echo "The Tailscale signing key is not in place yet."; exit 10
fi
if [ "$(cat "$src" 2>/dev/null)" != "$(render)" ]; then
  echo "The Tailscale apt repository is not set up as expected."; exit 10
fi
if ! dpkg-query -W -f='${Status}' tailscale 2>/dev/null | grep -q 'install ok installed'; then
  echo "The tailscale package is not installed."; exit 10
fi
if ! systemctl is-enabled --quiet tailscaled || ! systemctl is-active --quiet tailscaled; then
  echo "tailscaled is not enabled and running."; exit 10
fi

prefs=$(tailscale debug prefs 2>/dev/null || true)
pref() { sed -n -E "s/^[[:space:]]*\"$1\": \"?([^\",]*)\"?,?\$/\1/p" <<<"$prefs" | head -n 1; }
case "$(pref LoggedOut)" in
  true)
    if [ -z "$authkey" ]; then
      echo "Tailscale is installed; this machine is not signed in, which is left to you (sudo tailscale up)."
      exit 0
    fi
    echo "This machine is not signed in to Tailscale yet."; exit 10 ;;
  false) ;;
  *) echo "tailscaled runs but does not answer, so its settings cannot be read."; exit 1 ;;
esac
if [ "$(pref Hostname)" != "$name" ] || [ "$(pref RouteAll)" != "$routes" ] || [ "$(pref RunSSH)" != "$tsssh" ]; then
  echo "The Tailscale machine name, subnet routes or Tailscale SSH differ from these settings."; exit 10
fi
if [ "$(pref WantRunning)" = false ]; then
  echo "This machine is signed in to Tailscale but switched off with tailscale down, which is left as it is."
  exit 0
fi
echo "Tailscale runs and this machine is signed in with these settings."
