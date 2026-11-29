# Remove /usr/local/go and the PATH snippet. GOPATH folders (~/go by default), the module
# and build caches and your projects are not touched.
export LC_ALL=C
rm -rf /usr/local/go
rm -f /etc/profile.d/senvakara-go.sh
echo "Go is removed from /usr/local/go. Each user's GOPATH (~/go by default) and Go caches were left in place."
