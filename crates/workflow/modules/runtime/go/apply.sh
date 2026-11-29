# Download the official Go archive from go.dev, check its SHA-256 against the value
# pinned below (from https://go.dev/dl/?mode=json), replace /usr/local/go with it as
# go.dev/doc/install says (never untar over an existing tree) and add the PATH snippet.
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
lock=(-o DPkg::Lock::Timeout=300)
snippet=/etc/profile.d/senvakara-go.sh

arch=$(dpkg --print-architecture)
case "$SV_VERSION/$arch" in
  1.27.4/amd64) sum=7226736c2339719cda28fbf3a54d71aa63bcefe376e98cef00034268dab24840 ;;
  1.27.4/arm64) sum=3392582988a273a87ab5043ee1b2c9c17a2c3c00580bf9326c47a2e0aaaeac92 ;;
  1.26.11/amd64) sum=9849f4e04ee35303714e34fbc3ac8ab44ea3e448a95aa182f91e3b9b79c710ec ;;
  1.26.11/arm64) sum=6c2f29b458b5add0835f18b776f69c8881a6d88428f1484a6da55755e620757e ;;
  */amd64|*/arm64) echo "Go $SV_VERSION is not one of the versions this node knows."; exit 2 ;;
  *) echo "Go is only set up for amd64 and arm64, this host is $arch."; exit 2 ;;
esac
render() {
  echo "# Written by Senvakara (Go node). Change it there."
  echo 'case ":$PATH:" in *:/usr/local/go/bin:*) ;; *) PATH="$PATH:/usr/local/go/bin" ;; esac'
  echo 'case ":$PATH:" in *:"$HOME/go/bin":*) ;; *) PATH="$PATH:$HOME/go/bin" ;; esac'
  echo 'export PATH'
}

if [ "$(/usr/local/go/bin/go version 2>/dev/null || true)" != "go version go$SV_VERSION linux/$arch" ]; then
  apt-get -q "${lock[@]}" update
  apt-get -y -q "${lock[@]}" install ca-certificates curl tar gzip

  file="go$SV_VERSION.linux-$arch.tar.gz"
  dl=$(mktemp -d)
  stage=$(mktemp -d /usr/local/.senvakara-go.XXXXXX)
  trap 'rm -rf "$dl" "$stage"' EXIT
  curl -fsSL --retry 3 -o "$dl/$file" "https://go.dev/dl/$file"
  if ! echo "$sum  $dl/$file" | sha256sum -c --quiet - >/dev/null 2>&1; then
    echo "The downloaded $file does not have the expected SHA-256 checksum."
    exit 1
  fi
  # Unpack beside the old tree, then swap, so a failed unpack leaves the old Go in place.
  tar -C "$stage" --no-same-owner -xzf "$dl/$file"
  rm -rf /usr/local/go
  mv "$stage/go" /usr/local/go
fi

tmp=$(mktemp)
render >"$tmp"
if ! cmp -s "$tmp" "$snippet"; then
  install -m 0644 "$tmp" "$snippet"
fi
rm -f "$tmp"
/usr/local/go/bin/go version
echo "New login shells find go on PATH; scripts that do not read /etc/profile can call /usr/local/go/bin/go."
