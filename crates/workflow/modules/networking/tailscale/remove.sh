# Sign the machine out of the tailnet, stop tailscaled, remove (not purge) the tailscale
# package and remove Tailscale's repository and key. The node state stays in
# /var/lib/tailscale. Refuses while an SSH session runs over Tailscale: it would be cut.
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
lock=(-o DPkg::Lock::Timeout=300)

if command -v ss >/dev/null 2>&1; then
  peers=$(ss -Htn state established "( sport = :${SV_SESSION_PORT:-22} )" 2>/dev/null |
    awk '{ print $(NF) }' | sed -E 's/^\[(.*)\]:[0-9]+$/\1/; s/^([0-9.]+):[0-9]+$/\1/; s/^::ffff://')
  for p in $peers; do
    if [[ "$p" =~ ^100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\. ]] || [[ "$p" == fd7a:115c:a1e0:* ]]; then
      echo "An SSH session runs over Tailscale and removing it would cut that session; remove it from a connection that does not use Tailscale."
      exit 2
    fi
  done
fi

if command -v tailscale >/dev/null 2>&1; then
  tailscale logout 2>/dev/null || true
fi
systemctl disable --now tailscaled 2>/dev/null || true
apt-get -y -q "${lock[@]}" remove tailscale 2>/dev/null || true
apt-get -y -q "${lock[@]}" autoremove
rm -f /etc/apt/sources.list.d/tailscale.sources /etc/apt/keyrings/tailscale.gpg
apt-get -q "${lock[@]}" update || true
echo "Tailscale is removed and this machine was signed out. Its state was left in /var/lib/tailscale; delete the machine in the Tailscale admin console if it is still listed."
