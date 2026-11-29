# Create this deployment's ed25519 deploy key if it is missing and print its public half.
# Changes nothing else. The only line on stdout is SV_DEPLOY_KEY <public key>; Senvakara
# registers that key, read-only, on the repository from this PC.
export LC_ALL=C
name=$SV_NAME
if ! [[ "$name" =~ ^[a-z0-9][a-z0-9_-]{1,46}$ ]]; then
  echo "The deployment name must be 2 to 47 lowercase letters, digits, - or _, starting with a letter or digit (it names a Docker compose project), for example shop-api." >&2
  exit 2
fi
dir=/opt/senvakara/deploy/$name
keydir=$dir/key
key=$keydir/id_ed25519
if ! command -v ssh-keygen >/dev/null 2>&1; then
  echo "ssh-keygen is missing: install the openssh-client package first." >&2
  exit 2
fi
install -d -m 0755 /opt/senvakara /opt/senvakara/deploy "$dir"
install -d -m 0700 "$keydir"
if [ ! -s "$key" ]; then
  rm -f "$key" "$key.pub"
  (umask 077 && ssh-keygen -q -t ed25519 -N '' -C "senvakara-deploy-$name" -f "$key" >/dev/null)
elif [ ! -s "$key.pub" ]; then
  tmp=$(mktemp "$keydir/.pub.XXXXXX")
  ssh-keygen -y -f "$key" >"$tmp"
  install -m 0644 "$tmp" "$key.pub"
  rm -f "$tmp"
fi
chmod 0600 "$key"
pub=$(head -n 1 "$key.pub")
echo "SV_DEPLOY_KEY $pub"
