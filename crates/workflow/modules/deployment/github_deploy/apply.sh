# Clone or update the GitHub repository over SSH with this deployment's deploy key, then build
# it: docker compose up, or the build command and an optional unit restart. Untracked files (an
# .env you placed) are kept: the working tree is reset, never cleaned.
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
lock=(-o DPkg::Lock::Timeout=300)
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
compose_file=$SV_COMPOSE_FILE
dir=/opt/senvakara/deploy/$name
keydir=$dir/key
key=$keydir/id_ed25519
work=$dir/repo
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
    case "$compose_file" in
      /* | *..*)
        echo "The compose file must be a path inside the repository, without .., for example compose.yaml."
        exit 2
        ;;
    esac
    ;;
  command)
    if [ -z "${SV_COMMAND:-}" ]; then
      echo "Command mode needs a build command."
      exit 2
    fi
    ;;
esac
if [ ! -s "$key" ]; then
  echo "The deploy key $key is missing: key.sh did not run."
  exit 3
fi

if ! command -v git >/dev/null 2>&1 || ! command -v ssh >/dev/null 2>&1; then
  apt-get -q "${lock[@]}" update
  apt-get -y -q "${lock[@]}" install git openssh-client
fi
install -d -m 0755 "$dir"
install -d -m 0700 "$keydir"
install -m 0644 "$SV_MODULE_DIR/github_host_key" "$keydir/known_hosts"
export GIT_SSH_COMMAND="ssh -i '$key' -o IdentitiesOnly=yes -o IdentityAgent=none -o UserKnownHostsFile='$keydir/known_hosts' -o GlobalKnownHostsFile=/dev/null -o StrictHostKeyChecking=yes -o HostKeyAlgorithms=ssh-ed25519 -o BatchMode=yes"
fetch_failed() {
  echo "git could not fetch $branch from $repo: the deploy key may not be registered on the repository, the branch may be missing, or github.com is not reachable over SSH."
  exit 3
}

if [ -d "$work/.git" ]; then
  if [ "$(git -C "$work" remote get-url origin 2>/dev/null || true)" != "$url" ]; then
    git -C "$work" remote set-url origin "$url"
  fi
  git -C "$work" fetch --quiet origin "refs/heads/$branch" || fetch_failed
  git -C "$work" checkout --quiet --force -B "$branch" FETCH_HEAD
  git -C "$work" reset --quiet --hard FETCH_HEAD
elif [ -e "$work" ]; then
  echo "$work exists but is not a git clone: move it away, then run again."
  exit 3
else
  git clone --quiet --branch "$branch" --single-branch "$url" "$work" || fetch_failed
fi
sha=$(git -C "$work" rev-parse HEAD)
short=${sha:0:7}

# A build that stops halfway leaves no marker, so check.sh asks for another run.
rm -f "$marker"
if [ "$SV_MODE" = compose ]; then
  file=$work/$compose_file
  if [ ! -f "$file" ]; then
    echo "$compose_file is not in $repo at $short."
    exit 3
  fi
  docker compose -p "sv-$name" -f "$file" up -d --build --remove-orphans
else
  (cd "$work" && bash -euo pipefail -c "$SV_COMMAND")
  if [ -n "${SV_UNIT:-}" ]; then
    systemctl restart "$SV_UNIT"
  fi
fi

# The marker holds no secret: health.sh reads the deployed commit from it as the signed-in user.
tmp=$(mktemp "$dir/.deployed.XXXXXX")
{
  echo "$sha"
  render_settings
} >"$tmp"
install -m 0644 "$tmp" "$marker"
rm -f "$tmp"
echo "$repo $branch at $short"
