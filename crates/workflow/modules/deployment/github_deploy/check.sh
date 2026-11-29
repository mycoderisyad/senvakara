# Read-only. Up to date when the repository is cloned from the wanted GitHub repository, sits
# at the newest commit of the branch, its last build with these settings finished and what it
# started still runs.
export LC_ALL=C
name=$SV_NAME
if ! [[ "$name" =~ ^[a-z0-9][a-z0-9_-]{1,46}$ ]]; then
  echo "The deployment name must be 2 to 47 lowercase letters, digits, - or _, starting with a letter or digit (it names a Docker compose project), for example shop-api."
  exit 2
fi
repo=${SV_SOURCE_REPO:-}
branch=${SV_SOURCE_BRANCH:-}
if [ -z "$repo" ] || [ -z "$branch" ]; then
  echo "No GitHub repository node feeds this node: connect one with \"uses the service of\"."
  exit 2
fi
dir=/opt/senvakara/deploy/$name
work=$dir/repo
key=$dir/key/id_ed25519
marker=$dir/deployed
url="git@github.com:${repo}.git"
render_settings() {
  printf 'mode=%s compose_file=%s unit=%s command=%s\n' "$SV_MODE" "$SV_COMPOSE_FILE" "${SV_UNIT:-}" \
    "$(printf '%s' "${SV_COMMAND:-}" | sha256sum | cut -d' ' -f1)"
}
case "$SV_MODE" in
  compose)
    if ! docker compose version >/dev/null 2>&1; then
      echo "Docker Engine with the compose plugin is not installed: add a Docker Engine node first."
      exit 2
    fi
    ;;
  command)
    if [ -z "${SV_COMMAND:-}" ]; then
      echo "Command mode needs a build command."
      exit 2
    fi
    ;;
esac
if ! command -v git >/dev/null 2>&1; then
  echo "git is not installed."
  exit 10
fi
if [ ! -d "$work/.git" ]; then
  echo "$repo is not cloned into $work yet."
  exit 10
fi
origin=$(git -C "$work" remote get-url origin 2>/dev/null || true)
if [ "$origin" != "$url" ]; then
  echo "$work is a clone of ${origin:-an unknown repository}, not $url."
  exit 10
fi
export GIT_SSH_COMMAND="ssh -i '$key' -o IdentitiesOnly=yes -o IdentityAgent=none -o UserKnownHostsFile='$SV_MODULE_DIR/github_host_key' -o GlobalKnownHostsFile=/dev/null -o StrictHostKeyChecking=yes -o HostKeyAlgorithms=ssh-ed25519 -o BatchMode=yes"
rc=0
out=$(git -C "$work" ls-remote --exit-code origin "refs/heads/$branch" 2>&1) || rc=$?
if [ "$rc" -eq 2 ]; then
  echo "The branch $branch does not exist in $repo."
  exit 3
fi
if [ "$rc" -ne 0 ]; then
  last=$(printf '%s\n' "$out" | tail -n 1)
  echo "git could not read $repo from GitHub: the deploy key may not be registered on the repository, the branch $branch may be missing, or github.com is not reachable over SSH ($last)."
  exit 3
fi
want=$(printf '%s\n' "$out" | awk -v ref="refs/heads/$branch" '$2 == ref { print $1; exit }')
have=$(git -C "$work" rev-parse HEAD 2>/dev/null || true)
if [ -z "$want" ]; then
  echo "GitHub gave no commit for $branch in $repo."
  exit 3
fi
if [ "$have" != "$want" ]; then
  echo "$branch is at ${want:0:7}, deployed ${have:0:7}."
  exit 10
fi
if [ "$(head -n 1 "$marker" 2>/dev/null)" != "$want" ]; then
  echo "The last build of ${want:0:7} did not finish."
  exit 10
fi
if [ "$(sed -n 2p "$marker")" != "$(render_settings)" ]; then
  echo "The build settings changed since ${want:0:7} was deployed."
  exit 10
fi
if [ "$SV_MODE" = compose ]; then
  running=$(docker compose -p "sv-$name" ps --status running --quiet 2>/dev/null | grep -c . || true)
  if [ "$running" -eq 0 ]; then
    echo "No container of sv-$name is running."
    exit 10
  fi
elif [ -n "${SV_UNIT:-}" ] && ! systemctl is-active --quiet "$SV_UNIT"; then
  echo "$SV_UNIT is not running."
  exit 10
fi
echo "Up to date at ${want:0:7}."
