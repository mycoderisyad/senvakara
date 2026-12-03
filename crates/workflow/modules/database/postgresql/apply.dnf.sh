# Add the PostgreSQL (PGDG) yum repository, install postgresql<major>-server, initialise the
# cluster and start it. Vendor steps (the setup script https://www.postgresql.org/download/linux/redhat/
# generates): install pgdg-<redhat|fedora>-repo-latest.noarch.rpm from
# https://download.postgresql.org/pub/repos/yum/reporpms/, install postgresql<major>-server,
# run /usr/pgsql-<major>/bin/postgresql-<major>-setup initdb, enable and start postgresql-<major>.
# The repository supports RHEL, Rocky Linux and AlmaLinux 9 and 10 (x86_64 and aarch64) and
# Fedora 44 and 45 (x86_64); Fedora 43 has none (checked on download.postgresql.org). The
# vendor does not recommend Fedora for servers. Its AppStream "module disable" step is for
# RHEL 8 only, so it is not done here. The key arrives with the repository package and is not
# checked against a fingerprint by this script.
# PostgreSQL keeps its default of listening on localhost only. SELinux stays enforcing: the
# packages ship their own policy for port 5432 and /var/lib/pgsql.
export LC_ALL=C
. /etc/os-release
case "$ID" in
  fedora) prefix=fedora; slot=F-${VERSION_ID%%.*}; pkg=pgdg-fedora-repo ;;
  rhel | rocky | almalinux) prefix=redhat; slot=EL-${VERSION_ID%%.*}; pkg=pgdg-redhat-repo ;;
  *) echo "The PostgreSQL repository is set up for Fedora and RHEL-compatible systems, this host is $ID."; exit 2 ;;
esac
arch=$(uname -m)
case "$arch" in
  x86_64) ;;
  aarch64) [ "$prefix" = redhat ] || { echo "The PostgreSQL repository has no Fedora packages for $arch."; exit 2; } ;;
  *) echo "The PostgreSQL repository has no packages for $arch."; exit 2 ;;
esac
major=$SV_MAJOR
data=/var/lib/pgsql/$major/data

if ! rpm -q "$pkg" >/dev/null 2>&1; then
  dnf -y install "https://download.postgresql.org/pub/repos/yum/reporpms/$slot-$arch/pgdg-$prefix-repo-latest.noarch.rpm"
fi
dnf -y install "postgresql$major-server"

if [ ! -s "$data/PG_VERSION" ]; then
  "/usr/pgsql-$major/bin/postgresql-$major-setup" initdb
fi
systemctl enable --now "postgresql-$major"
echo "PostgreSQL $major is installed and listens on localhost port 5432 unless another cluster already uses it."
