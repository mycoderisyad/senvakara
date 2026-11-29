# Stop what this deployment started. The folder with the repository and the deploy key stays,
# and so do compose volumes; the deploy key on GitHub must be removed there.
export LC_ALL=C
name=$SV_NAME
if ! [[ "$name" =~ ^[a-z0-9][a-z0-9_-]{1,46}$ ]]; then
  echo "The deployment name must be 2 to 47 lowercase letters, digits, - or _, starting with a letter or digit (it names a Docker compose project), for example shop-api."
  exit 2
fi
dir=/opt/senvakara/deploy/$name
if [ "$SV_MODE" = compose ]; then
  if docker compose version >/dev/null 2>&1; then
    docker compose -p "sv-$name" down
  fi
  echo "The sv-$name containers are stopped and removed; their volumes are kept."
elif [ -n "${SV_UNIT:-}" ]; then
  systemctl stop "$SV_UNIT" || true
  echo "$SV_UNIT is stopped. Anything else the build command started is still there: stop it by hand."
else
  echo "Senvakara does not know what the build command started, so nothing was stopped: stop it by hand."
fi
# Without the marker, check.sh asks for a new run before this counts as deployed again.
rm -f "$dir/deployed"
echo "The repository is left in $dir/repo and the deploy key in $dir/key. Remove the deploy key senvakara-deploy-$name in the repository's settings on GitHub (Settings, Deploy keys), and delete $dir when you no longer need it."
