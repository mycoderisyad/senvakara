# Stop and remove the n8n container and its files; the data is kept.
export LC_ALL=C
dir=/opt/senvakara/apps/n8n
if docker compose version >/dev/null 2>&1; then
  docker compose -p sv-n8n down
fi
rm -f "$dir/compose.yml" "$dir/.env"
rmdir "$dir" 2>/dev/null || true
echo "n8n is stopped and removed. Its data (workflows, saved credentials, the SQLite database) was kept in the Docker volume sv-n8n_data."
echo "To delete it for good, run as root: docker volume rm sv-n8n_data"
echo "Note: a later install needs the same encryption key, or n8n will refuse to start on the kept data."
