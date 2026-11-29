# Stop Valkey, remove (not purge) its packages, the Senvakara settings file (it holds the
# password), the service drop-in and the backports file this node added.
# Saved data stays in /var/lib/valkey and the packaged settings in /etc/valkey.
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
lock=(-o DPkg::Lock::Timeout=300)
systemctl disable --now valkey-server 2>/dev/null || true
rm -f /etc/systemd/system/valkey-server.service.d/senvakara.conf /etc/valkey/senvakara.conf
rmdir /etc/systemd/system/valkey-server.service.d 2>/dev/null || true
systemctl daemon-reload
apt-get -y -q "${lock[@]}" remove valkey-server valkey-tools 2>/dev/null || true
apt-get -y -q "${lock[@]}" autoremove
if [ -f /etc/apt/sources.list.d/debian-backports.sources ]; then
  rm -f /etc/apt/sources.list.d/debian-backports.sources
  apt-get -q "${lock[@]}" update || true
fi
echo "Valkey is removed. Saved data was left in /var/lib/valkey and the packaged settings in /etc/valkey."
