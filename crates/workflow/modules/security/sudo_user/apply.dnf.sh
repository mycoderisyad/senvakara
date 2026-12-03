# Fedora / RHEL family: create the user (if needed), add it to wheel, add
# the key, and write or remove the passwordless sudoers drop-in. Nothing that
# is there already is removed: other keys in authorized_keys stay.
# Admin group: on Fedora it is wheel, which /etc/sudoers lets use sudo
# (https://docs.fedoraproject.org/en-US/quick-docs/adding_user_to_sudoers_file/).
export LC_ALL=C
selinux_on() { command -v selinuxenabled >/dev/null 2>&1 && selinuxenabled && command -v restorecon >/dev/null 2>&1; }
user=$SV_USERNAME
if [ "$user" = root ]; then
  echo "Choose a user other than root." >&2
  exit 2
fi
if ! command -v sudo >/dev/null 2>&1; then
  echo "sudo is not installed on this host (dnf install sudo), so the new user could not use it." >&2
  exit 3
fi

# The key was checked in Senvakara; ssh-keygen checks it once more.
tmp=$(mktemp)
printf '%s\n' "$SV_PUBLIC_KEY" >"$tmp"
if ! ssh-keygen -l -f "$tmp" >/dev/null 2>&1; then
  rm -f "$tmp"
  echo "ssh-keygen does not accept the public key." >&2
  exit 2
fi
rm -f "$tmp"

if ! id "$user" >/dev/null 2>&1; then
  # Explicit, because useradd's defaults come from /etc/default/useradd and
  # /etc/login.defs, which differ between images.
  useradd --create-home --shell /bin/bash "$user"
  echo "Created user $user."
fi
usermod -aG wheel "$user"

home=$(getent passwd "$user" | cut -d: -f6)
group=$(id -gn "$user")
# Root writes into the user's home: never follow a link planted there.
for path in "$home/.ssh" "$home/.ssh/authorized_keys"; do
  if [ -L "$path" ]; then
    echo "$path is a symbolic link; fix it by hand first." >&2
    exit 2
  fi
done
install -d -m 0700 -o "$user" -g "$group" "$home/.ssh"
keys="$home/.ssh/authorized_keys"
[ -e "$keys" ] || install -m 0600 -o "$user" -g "$group" /dev/null "$keys"
key=$(printf '%s' "$SV_PUBLIC_KEY" | awk '{ print $1 " " $2 }')
if ! grep -qF -- "$key" "$keys"; then
  printf '%s\n' "$SV_PUBLIC_KEY" >>"$keys"
  echo "Added the key to $keys."
fi
chown "$user:$group" "$home/.ssh" "$keys"
chmod 0700 "$home/.ssh"
chmod 0600 "$keys"
# Under SELinux sshd reads only files labelled ssh_home_t; a folder made by
# root here may carry another label, so put the policy's labels on it.
if selinux_on; then
  restorecon -R "$home/.ssh"
fi

sudoers="/etc/sudoers.d/90-senvakara-$user"
if [ "$SV_PASSWORDLESS_SUDO" = 1 ]; then
  tmp=$(mktemp)
  printf '%s ALL=(ALL:ALL) NOPASSWD: ALL\n' "$user" >"$tmp"
  # visudo checks the drop-in before it can reach /etc/sudoers.d.
  visudo -cf "$tmp" >/dev/null
  install -m 0440 "$tmp" "$sudoers"
  rm -f "$tmp"
  if selinux_on; then
    restorecon "$sudoers"
  fi
  echo "$user may use sudo without a password."
else
  rm -f "$sudoers"
fi

# Some images ship /etc/sudoers with the %wheel line commented out.
if sudo -l -U "$user" 2>/dev/null | grep -q 'is not allowed to run sudo'; then
  echo "$user is in wheel, but this host's /etc/sudoers does not let wheel use sudo. Turn on the %wheel line with visudo, or turn on sudo without a password here." >&2
  exit 3
fi
if [ "$SV_PASSWORDLESS_SUDO" != 1 ] && passwd -S "$user" | awk '{ exit !($2 == "L" || $2 == "LK" || $2 == "NP") }'; then
  echo "Note: $user has no password yet, so sudo cannot be used as $user until one is set (sudo passwd $user)."
fi
