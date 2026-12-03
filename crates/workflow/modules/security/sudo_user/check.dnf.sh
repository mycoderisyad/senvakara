# Read-only. Fedora / RHEL family: up to date when the user exists, is in
# wheel and may use sudo, has the key in a private authorized_keys with the
# SELinux labels the policy wants, and the sudoers drop-in matches the
# passwordless setting.
export LC_ALL=C
selinux_on() { command -v selinuxenabled >/dev/null 2>&1 && selinuxenabled && command -v restorecon >/dev/null 2>&1; }
user=$SV_USERNAME
if [ "$user" = root ]; then
  echo "Choose a user other than root." >&2
  exit 2
fi
if ! id "$user" >/dev/null 2>&1; then
  echo "User $user does not exist yet."
  exit 10
fi
if ! id -nG "$user" | tr ' ' '\n' | grep -qx wheel; then
  echo "$user is not in the wheel group."
  exit 10
fi

home=$(getent passwd "$user" | cut -d: -f6)
keys="$home/.ssh/authorized_keys"
key=$(printf '%s' "$SV_PUBLIC_KEY" | awk '{ print $1 " " $2 }')
if [ ! -f "$keys" ] || [ -L "$keys" ] || ! grep -qF -- "$key" "$keys"; then
  echo "The key is not in $keys yet."
  exit 10
fi
if [ "$(stat -c '%a %U' "$home/.ssh")" != "700 $user" ] || [ "$(stat -c '%a %U' "$keys")" != "600 $user" ]; then
  echo "$home/.ssh is not private to $user."
  exit 10
fi
# restorecon -n only reports what it would relabel.
if selinux_on && [ -n "$(restorecon -nvR "$home/.ssh" 2>/dev/null)" ]; then
  echo "$home/.ssh does not carry the SELinux labels sshd needs."
  exit 10
fi

sudoers="/etc/sudoers.d/90-senvakara-$user"
if [ "$SV_PASSWORDLESS_SUDO" = 1 ]; then
  if [ "$(cat "$sudoers" 2>/dev/null)" != "$user ALL=(ALL:ALL) NOPASSWD: ALL" ]; then
    echo "Passwordless sudo is not set up for $user."
    exit 10
  fi
elif [ -e "$sudoers" ]; then
  echo "$sudoers still allows sudo without a password."
  exit 10
fi
if ! command -v sudo >/dev/null 2>&1; then
  echo "sudo is not installed on this host." >&2
  exit 2
fi
if sudo -l -U "$user" 2>/dev/null | grep -q 'is not allowed to run sudo'; then
  echo "$user is in wheel, but /etc/sudoers does not let wheel use sudo."
  exit 10
fi
echo "$user can sign in with the key and use sudo."
