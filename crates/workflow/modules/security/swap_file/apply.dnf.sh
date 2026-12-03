# Fedora and the RHEL family: as apply.sh, except that on btrfs (the default of Fedora's cloud
# images) the file is made by `btrfs filesystem mkswapfile`. The SELinux label of the file is
# left as the policy gives it (not verified for every release: Red Hat and Fedora publish no
# current procedure for swap files, and a relabel can break hibernation).
# Create (or resize) /swapfile, turn it on, list it in /etc/fstab.
export LC_ALL=C
file=/swapfile
want=$((SV_SIZE_MB * 1024 * 1024))

if [ -e "$file" ] && [ ! -f "$file" ]; then
  echo "$file exists but is not a regular file; nothing was changed." >&2
  exit 3
fi
if [ -f "$file" ] && [ "$(stat -c %s "$file")" -ne "$want" ]; then
  swapoff "$file" 2>/dev/null || true
  rm -f "$file"
  echo "Removed the old $file to make it $SV_SIZE_MB MB."
fi

if [ ! -f "$file" ]; then
  free=$(df --output=avail -B1 / | tail -n 1)
  if [ "$free" -lt $((want + 1024 * 1024 * 1024)) ]; then
    echo "Not enough free disk: $SV_SIZE_MB MB plus 1 GB to spare is needed." >&2
    exit 3
  fi
  if [ "$(stat -f -c %T /)" = btrfs ]; then
    # btrfs needs a NODATACOW, preallocated file; `btrfs filesystem mkswapfile` (btrfs-progs
    # 6.1 and later, kernel 5.0 and later) makes and formats one in a single command:
    # https://btrfs.readthedocs.io/en/latest/Swapfile.html
    # A subvolume holding an active swap file cannot be snapshotted.
    if ! btrfs filesystem mkswapfile --size "${SV_SIZE_MB}M" "$file" >/dev/null; then
      rm -f "$file"
      echo "btrfs could not make $file (it needs btrfs-progs 6.1 or later and a single-device filesystem); nothing was changed." >&2
      exit 3
    fi
    echo "Created $file ($SV_SIZE_MB MB) with btrfs filesystem mkswapfile."
  else
    (umask 077 && fallocate -l "$want" "$file") || {
      rm -f "$file"
      (umask 077 && dd if=/dev/zero of="$file" bs=1M count="$SV_SIZE_MB" status=none)
    }
    chmod 0600 "$file"
    mkswap "$file" >/dev/null
    echo "Created $file ($SV_SIZE_MB MB)."
  fi
fi

if ! swapon --show=NAME --noheadings | grep -qx "$file"; then
  swapon "$file"
fi
if ! grep -qE "^$file[[:space:]]+none[[:space:]]+swap[[:space:]]" /etc/fstab; then
  printf '%s none swap sw 0 0\n' "$file" >>/etc/fstab
fi
swapon --show
