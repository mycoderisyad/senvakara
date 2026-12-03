# Stop PostgreSQL, remove the packages of the chosen major and, when no other PGDG server is left,
# the PGDG repository package. Databases stay in /var/lib/pgsql/<major> (rpm leaves a data
# folder it did not create) and settings in the same folder.
export LC_ALL=C
major=$SV_MAJOR
systemctl disable --now "postgresql-$major" 2>/dev/null || true
installed=()
for p in "postgresql$major-server" "postgresql$major-contrib" "postgresql$major"; do
  if rpm -q "$p" >/dev/null 2>&1; then installed+=("$p"); fi
done
if [ ${#installed[@]} -gt 0 ]; then
  dnf -y remove "${installed[@]}"
fi
others=$(rpm -qa 'postgresql[0-9]*-server' || true)
if [ -z "$others" ]; then
  for p in pgdg-redhat-repo pgdg-fedora-repo; do
    if rpm -q "$p" >/dev/null 2>&1; then dnf -y remove "$p"; fi
  done
fi
echo "PostgreSQL $major is removed. Databases were left in /var/lib/pgsql/$major and settings in /var/lib/pgsql/$major/data."
