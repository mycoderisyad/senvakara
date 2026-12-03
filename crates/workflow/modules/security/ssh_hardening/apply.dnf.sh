# Fedora / RHEL family. Write the drop-in, test it with sshd -t, then reload
# sshd without ending open sessions. Senvakara scheduled rollback.sh (this
# module's rollback.dnf.sh) before this ran; everything it restores or
# removes is written to $SV_GUARD_DIR first.
#
# Vendor documentation followed:
# - sshd_config(5): Include globs are read in lexical order and the first
#   value of a keyword wins, so 00-senvakara-*.conf comes before the
#   distribution's 50-redhat.conf (https://man.openbsd.org/sshd_config).
# - RHEL 9 "Securing networks", OpenSSH chapter: a non-default port needs
#   `semanage port -a -t ssh_port_t -p tcp <port>` (policycoreutils-python-utils)
#   and the port opened in firewalld; drop-ins named below 50 come before
#   50-redhat.conf (https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/9/html/securing_networks/assembly_using-secure-communications-between-two-systems-with-openssh_securing-networks).
# - firewall-cmd(1): without --permanent a change is runtime only, with it
#   only on reload or boot, so both are made, the runtime one first
#   (https://firewalld.org/documentation/man-pages/firewall-cmd.html).
export LC_ALL=C
conf=/etc/ssh/sshd_config.d/00-senvakara-hardening.conf
main=/etc/ssh/sshd_config
port=${SV_PORT:-}
selinux_on() { command -v selinuxenabled >/dev/null 2>&1 && selinuxenabled; }

# Anti-lockout (plan WF §4): never take away the way this session signs in.
if [ "$SV_DISABLE_PASSWORDS" = 1 ] && [ "$SV_SESSION_AUTH" != key ]; then
  echo "Senvakara signs in to this host with a password, so turning passwords off would lock it out. Switch the host to a key in Hosts, then run again." >&2
  exit 3
fi
if [ "$SV_PERMIT_ROOT_LOGIN" = no ] && [ "$SV_SESSION_USER" = root ]; then
  echo "Senvakara signs in to this host as root, so turning root sign-in off would lock it out. Switch the host in Hosts to your sudo user, then run again." >&2
  exit 3
fi
if ! grep -qiE '^[[:space:]]*Include[[:space:]]+/etc/ssh/sshd_config\.d/\*\.conf' "$main"; then
  echo "$main does not include /etc/ssh/sshd_config.d/*.conf, so a drop-in would not be read." >&2
  exit 3
fi

# The SELinux types tcp port $port carries, one per line (exact entries
# only; a range such as unreserved_port_t does not stop `semanage -a`).
port_types() {
  semanage port -l | awk -v p="$port" '$2 == "tcp" { for (i = 3; i <= NF; i++) { v = $i; sub(/,$/, "", v); if (v == p) print $1 } }' | sort -u
}
# The zones a connection can arrive in: the default zone and every zone
# bound to an interface or a source.
zones() {
  { firewall-cmd --get-default-zone; firewall-cmd --get-active-zones | awk '/^[^[:space:]]/ { print $1 }'; } | sort -u
}

# Refuse a port move this script cannot make safely, before anything changes.
label=no
if [ -n "$port" ]; then
  # sshd.socket listens on the port written in the unit, not on Port.
  if systemctl is-active --quiet sshd.socket; then
    echo "sshd is started through sshd.socket here, whose port is set in the socket unit, so moving the port in sshd_config would not move it. Change the socket unit by hand, or leave the port empty." >&2
    exit 3
  fi
  if selinux_on; then
    if ! command -v semanage >/dev/null 2>&1; then
      echo "SELinux is on, so sshd may only listen on ports labelled ssh_port_t, and semanage is missing. Install policycoreutils-python-utils (dnf install policycoreutils-python-utils), then run again." >&2
      exit 3
    fi
    types=$(port_types)
    if [ -z "$types" ]; then
      label=yes
    elif ! printf '%s\n' "$types" | grep -qx ssh_port_t; then
      echo "SELinux reserves tcp port $port for $(printf '%s' "$types" | tr '\n' ' '); choose another SSH port." >&2
      exit 3
    fi
  fi
  if [ "$port" != "$SV_SESSION_PORT" ] && ! systemctl is-active --quiet firewalld \
    && systemctl is-enabled --quiet firewalld 2>/dev/null; then
    echo "firewalld is enabled but not running, so the new port could not be opened in it and the next boot would block SSH. Start firewalld (or disable it), then run again." >&2
    exit 3
  fi
fi

# Backup for rollback.dnf.sh.
install -d -m 0700 "$SV_GUARD_DIR"
cp -a "$main" "$SV_GUARD_DIR/sshd_config"
if [ -f "$conf" ]; then
  cp -a "$conf" "$SV_GUARD_DIR/drop-in"
else
  touch "$SV_GUARD_DIR/drop-in.absent"
fi

restore() {
  cp -a "$SV_GUARD_DIR/sshd_config" "$main"
  if [ -f "$SV_GUARD_DIR/drop-in" ]; then
    cp -a "$SV_GUARD_DIR/drop-in" "$conf"
  else
    rm -f "$conf"
  fi
  if selinux_on; then
    restorecon "$main"
  fi
}

if [ -n "$port" ]; then
  # SELinux label before sshd can try to bind the port.
  if [ "$label" = yes ]; then
    semanage port -a -t ssh_port_t -p tcp "$port"
    echo "$port" >"$SV_GUARD_DIR/selinux-added"
    echo "SELinux now lets sshd listen on tcp port $port."
  fi
  # firewalld: open the new port wherever the session's port is open now,
  # before sshd moves. Rich rules and policies are not copied: when no zone
  # opens the session's port by port or service, the move is refused.
  if [ "$port" != "$SV_SESSION_PORT" ] && systemctl is-active --quiet firewalld; then
    old=$SV_SESSION_PORT
    opened=no
    for zone in $(zones); do
      target=$(firewall-cmd --permanent --zone="$zone" --get-target 2>/dev/null || true)
      if [ "$target" = ACCEPT ]; then
        opened=yes
        continue
      fi
      if firewall-cmd --zone="$zone" --query-port="$old/tcp" >/dev/null 2>&1 \
        || { [ "$old" = 22 ] && firewall-cmd --zone="$zone" --query-service=ssh >/dev/null 2>&1; }; then
        if ! firewall-cmd --zone="$zone" --query-port="$port/tcp" >/dev/null 2>&1; then
          firewall-cmd --zone="$zone" --add-port="$port/tcp" >/dev/null
          echo "runtime $zone $port/tcp" >>"$SV_GUARD_DIR/firewalld-added"
        fi
        if ! firewall-cmd --permanent --zone="$zone" --query-port="$port/tcp" >/dev/null 2>&1; then
          firewall-cmd --permanent --zone="$zone" --add-port="$port/tcp" >/dev/null
          echo "permanent $zone $port/tcp" >>"$SV_GUARD_DIR/firewalld-added"
        fi
        echo "firewalld zone $zone allows tcp port $port."
        opened=yes
      elif firewall-cmd --zone="$zone" --query-port="$port/tcp" >/dev/null 2>&1; then
        opened=yes
      fi
    done
    if [ "$opened" != yes ]; then
      echo "firewalld lets this session in through a rule Senvakara cannot copy (a rich rule or a policy), so port $port was not opened and sshd was not moved. Open tcp port $port in firewalld yourself, then run again." >&2
      exit 3
    fi
  fi
fi

tmp=$(mktemp)
{
  echo "# Written by Senvakara (SSH hardening node). Change it there."
  [ -n "$port" ] && echo "Port $port"
  echo "PermitRootLogin $SV_PERMIT_ROOT_LOGIN"
  if [ "$SV_DISABLE_PASSWORDS" = 1 ]; then
    echo "PasswordAuthentication no"
    echo "KbdInteractiveAuthentication no"
  fi
  echo "PermitEmptyPasswords no"
} >"$tmp"
install -m 0644 "$tmp" "$conf"
rm -f "$tmp"

if [ -n "$port" ]; then
  # Port lines add up; the drop-in's port replaces the main file's.
  sed -i -E 's/^[[:space:]]*[Pp][Oo][Rr][Tt][[:space:]]+/# Moved to sshd_config.d by Senvakara: &/' "$main"
fi
# New files and sed -i must keep the labels sshd may read (etc_t).
if selinux_on; then
  restorecon "$main" "$conf"
fi

if ! sshd -t; then
  restore
  echo "sshd -t refused the new settings; the previous files are back." >&2
  exit 4
fi

# A reload (SIGHUP) makes sshd read its files again; open sessions stay.
systemctl try-reload-or-restart sshd
if [ -n "$port" ]; then
  for _ in $(seq 1 20); do
    [ -n "$(ss -Hltn "sport = :$port")" ] && break
    sleep 0.5
  done
fi
echo "sshd reloaded with the new settings."
