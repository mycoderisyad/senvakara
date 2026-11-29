# Read-only. Up to date when /usr/local/go holds the chosen Go version for this machine's
# architecture and the PATH snippet in /etc/profile.d is in place.
export LC_ALL=C
snippet=/etc/profile.d/senvakara-go.sh

arch=$(dpkg --print-architecture)
case "$arch" in
  amd64|arm64) ;;
  *) echo "Go is only set up for amd64 and arm64, this host is $arch."; exit 2 ;;
esac
render() {
  echo "# Written by Senvakara (Go node). Change it there."
  echo 'case ":$PATH:" in *:/usr/local/go/bin:*) ;; *) PATH="$PATH:/usr/local/go/bin" ;; esac'
  echo 'case ":$PATH:" in *:"$HOME/go/bin":*) ;; *) PATH="$PATH:$HOME/go/bin" ;; esac'
  echo 'export PATH'
}

have=$(/usr/local/go/bin/go version 2>/dev/null || true)
if [ "$have" != "go version go$SV_VERSION linux/$arch" ]; then
  echo "Go $SV_VERSION is not installed in /usr/local/go (found: ${have:-none})."; exit 10
fi
if [ "$(cat "$snippet" 2>/dev/null)" != "$(render)" ]; then
  echo "The PATH snippet $snippet is not in place yet."; exit 10
fi
echo "Go $SV_VERSION is installed in /usr/local/go."
