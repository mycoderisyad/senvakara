# Read-only. Fedora / RHEL family: up to date when firewalld runs, starts at
# boot, its default zone does not accept everything, and the default zone
# and every zone bound to an interface or a source allow every SSH port and
# every port asked for, in the runtime and the saved configuration (the
# model is described in apply.dnf.sh).
export LC_ALL=C

if ! command -v firewall-cmd >/dev/null 2>&1; then
  echo "firewalld is not installed."
  exit 10
fi
if ! systemctl is-active --quiet firewalld; then
  echo "firewalld is not running."
  exit 10
fi
if ! systemctl is-enabled --quiet firewalld; then
  echo "firewalld is not enabled, so the rules would not come back after a reboot."
  exit 10
fi
default_zone=$(firewall-cmd --get-default-zone)
if [ "$(firewall-cmd --permanent --zone="$default_zone" --get-target)" = ACCEPT ]; then
  echo "firewalld's default zone $default_zone accepts every connection."
  exit 10
fi

# The session's port and every port sshd is configured for.
ssh_ports=$( { echo "$SV_SESSION_PORT"; { sshd -T 2>/dev/null || true; } | awk '$1 == "port" { print $2 }'; } | sort -un)
rules=$(
  for p in $ssh_ports; do echo "$p/tcp"; done
  for r in ${SV_ALLOW:-}; do case $r in */*) echo "$r" ;; *) printf '%s/tcp\n%s/udp\n' "$r" "$r" ;; esac; done
)
zones=$( { echo "$default_zone"; firewall-cmd --get-active-zones | awk '/^[^[:space:]]/ { print $1 }'; } | sort -u)
saved_zones=" $(firewall-cmd --permanent --get-zones) "
for zone in $zones; do
  for rule in $rules; do
    if ! firewall-cmd --zone="$zone" --query-port="$rule" >/dev/null 2>&1; then
      echo "firewalld zone $zone does not allow $rule yet."
      exit 10
    fi
    case $saved_zones in *" $zone "*) ;; *) continue ;; esac
    if ! firewall-cmd --permanent --zone="$zone" --query-port="$rule" >/dev/null 2>&1; then
      echo "firewalld zone $zone allows $rule only until the next reload or reboot."
      exit 10
    fi
  done
done
echo "firewalld is on (zones: $(printf '%s' "$zones" | tr '\n' ' ')) and allows: $(printf '%s' "$rules" | tr '\n' ' ')"
