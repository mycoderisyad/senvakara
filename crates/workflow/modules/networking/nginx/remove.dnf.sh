# Stop and remove nginx and the nginx.org dnf repository file. Keeps your own files in /etc/nginx
# (your sites; rpm also keeps a changed nginx.conf as .rpmsave) and /var/log/nginx in place.
# The signing key stays in rpm's key store; SELinux settings are not touched.
export LC_ALL=C
systemctl disable --now nginx 2>/dev/null || true
if rpm -q nginx >/dev/null 2>&1; then
  dnf -y remove nginx
fi
rm -f /etc/yum.repos.d/nginx.repo
echo "nginx was removed. Your own files stay in /etc/nginx and its logs in /var/log/nginx."
