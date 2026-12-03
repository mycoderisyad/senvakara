# Read-only. Up to date when the PGDG repository package is installed, postgresql<major>-server
# is installed, the cluster is initialised and postgresql-<major> is running. See apply.dnf.sh for
# the vendor documentation.
export LC_ALL=C
. /etc/os-release
case "$ID" in
  fedora) pkg=pgdg-fedora-repo ;;
  rhel | rocky | almalinux) pkg=pgdg-redhat-repo ;;
  *) echo "The PostgreSQL repository is set up for Fedora and RHEL-compatible systems, this host is $ID."; exit 2 ;;
esac
major=$SV_MAJOR

if ! rpm -q "$pkg" >/dev/null 2>&1; then
  echo "The PostgreSQL repository ($pkg) is not installed."
  exit 10
fi
if ! rpm -q "postgresql$major-server" >/dev/null 2>&1; then
  echo "postgresql$major-server is not installed."
  exit 10
fi
if [ ! -s "/var/lib/pgsql/$major/data/PG_VERSION" ]; then
  echo "The PostgreSQL $major cluster is not initialised yet."
  exit 10
fi
if ! systemctl is-active --quiet "postgresql-$major"; then
  echo "The PostgreSQL $major cluster is not running."
  exit 10
fi
if ! systemctl is-enabled --quiet "postgresql-$major"; then
  echo "The PostgreSQL $major cluster is not enabled, so it would be off after a reboot."
  exit 10
fi
echo "PostgreSQL $major is installed and running."
