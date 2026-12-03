# Senvakara host facts (ADR-035): read-only, as the signed-in user, never sudo.
# Sent on stdin of `bash -s` in one exec. Every line it prints is
# `SV_FACT <key> <value>`; the app ignores anything else.
export LC_ALL=C
set +e

fact() { printf 'SV_FACT %s %s\n' "$1" "$2"; }
# A tool counts when it is on PATH or in an sbin folder, which a normal
# user's PATH leaves out on Debian.
have() { command -v "$1" >/dev/null 2>&1 || [ -x "/usr/sbin/$1" ] || [ -x "/sbin/$1" ]; }

osr=/etc/os-release
[ -r "$osr" ] || osr=/usr/lib/os-release
osv() {
  [ -r "$osr" ] || return 0
  sed -n "s/^$1=//p" "$osr" | head -n 1 | tr -d "\"'"
}
id=$(osv ID)
like=$(osv ID_LIKE)
fact os_id "$id"
fact os_version "$(osv VERSION_ID)"
fact os_like "$like"
fact os_pretty "$(osv PRETTY_NAME)"
fact arch "$(uname -m 2>/dev/null)"

# The distribution's own package manager first, then whichever is there.
pkg=none
case " $id $like " in
  *" debian "* | *" ubuntu "*) have apt-get && pkg=apt ;;
  *" fedora "* | *" rhel "* | *" centos "* | *" rocky "* | *" almalinux "*) have dnf && pkg=dnf ;;
  *" alpine "*) have apk && pkg=apk ;;
  *" arch "*) have pacman && pkg=pacman ;;
  *" suse "* | *" opensuse "*) have zypper && pkg=zypper ;;
esac
if [ "$pkg" = none ]; then
  for t in apt-get:apt dnf:dnf apk:apk pacman:pacman zypper:zypper; do
    if have "${t%%:*}"; then pkg=${t#*:}; break; fi
  done
fi
fact pkg "$pkg"

if [ -d /run/systemd/system ]; then
  init=systemd
else
  init=$(cat /proc/1/comm 2>/dev/null)
fi
fact init "${init:-unknown}"

# Only whether sudo exists: `sudo -n` would log a failed sign-in.
if have sudo; then fact sudo yes; else fact sudo no; fi
if getent group sudo >/dev/null 2>&1; then
  fact admin_group sudo
elif getent group wheel >/dev/null 2>&1; then
  fact admin_group wheel
else
  fact admin_group none
fi

if have docker; then
  fact docker yes
  if timeout 5 docker compose version >/dev/null 2>&1; then fact compose yes; else fact compose no; fi
else
  fact docker no
  fact compose no
fi

virt=none
if have systemd-detect-virt; then
  virt=$(systemd-detect-virt 2>/dev/null)
  [ -n "$virt" ] || virt=none
fi
fact virt "$virt"

selinux=none
if have getenforce; then
  selinux=$(getenforce 2>/dev/null | tr 'A-Z' 'a-z')
elif [ -r /sys/fs/selinux/enforce ]; then
  if [ "$(cat /sys/fs/selinux/enforce 2>/dev/null)" = 1 ]; then selinux=enforcing; else selinux=permissive; fi
fi
fact selinux "${selinux:-none}"

# By the tool that is installed, not by whether it is switched on.
firewall=none
if have ufw; then
  firewall=ufw
elif have firewall-cmd; then
  firewall=firewalld
elif have nft; then
  firewall=nftables
fi
fact firewall "$firewall"

fact mem_mb "$(awk '$1 == "MemTotal:" { printf "%d", $2 / 1024 }' /proc/meminfo 2>/dev/null)"
# Only a hash of the machine id leaves the host.
if [ -r /etc/machine-id ] && have sha256sum; then
  fact machine_id_sha256 "$(sha256sum </etc/machine-id | cut -d ' ' -f 1)"
fi
fact user "$(id -un 2>/dev/null)"
fact uid "$(id -u 2>/dev/null)"
echo 'SV_FACT end 1'
