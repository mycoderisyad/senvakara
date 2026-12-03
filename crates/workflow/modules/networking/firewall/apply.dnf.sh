# Fedora / RHEL family: the same promise as the ufw variant, with firewalld.
# Senvakara scheduled rollback.sh (this module's rollback.dnf.sh) before this
# ran; the state and the configuration it restores are written to
# $SV_GUARD_DIR before anything changes.
#
# Model (firewalld zones, https://firewalld.org/documentation/zone/):
# - Zones touched: the default zone and every zone bound to an interface or
#   a source, because a connection can arrive in any of them.
# - "Deny incoming by default": a zone refuses what it does not allow unless
#   its target is ACCEPT. A default zone with target ACCEPT is refused here
#   rather than changed. Services and ports a zone already allows stay, as
#   existing ufw rules do; outgoing traffic is not filtered by zones.
# - Every SSH port (the session's and every one sshd is configured for) is
#   allowed in each of those zones before any other port, then the ports
#   asked for (a port without /tcp or /udp means both, as in ufw).
# - Each rule is added twice, to the runtime and to the permanent
#   configuration, runtime first (firewall-cmd(1): without --permanent a
#   change is runtime only, with it only after a reload or boot;
#   https://firewalld.org/documentation/man-pages/firewall-cmd.html). Not
#   --reload: it drops every runtime-only rule (fail2ban's bans, Docker's).
#   Not --runtime-to-permanent: it would make those runtime-only rules
#   permanent. Each runtime call is one small change, so SSH is never out.
# - firewalld not running: SSH is first allowed in the permanent
#   configuration with firewall-offline-cmd (for use while the service is
#   stopped; https://firewalld.org/documentation/man-pages/firewall-offline-cmd.html),
#   in every zone an interface may land in, and only then is it started.
export LC_ALL=C

# prepare.dnf.sh installed firewalld (stopped, disabled) before the guard.
if ! command -v firewall-cmd >/dev/null 2>&1; then
  echo "firewalld is not installed; prepare.dnf.sh did not install it, so nothing was changed." >&2
  exit 3
fi

install -d -m 0700 "$SV_GUARD_DIR"
if systemctl is-active --quiet firewalld; then echo active; else echo inactive; fi >"$SV_GUARD_DIR/was"
if systemctl is-enabled --quiet firewalld 2>/dev/null; then echo enabled; else echo disabled; fi >"$SV_GUARD_DIR/was-enabled"
if [ -d /etc/firewalld ]; then
  cp -a /etc/firewalld "$SV_GUARD_DIR/etc-firewalld"
else
  touch "$SV_GUARD_DIR/etc-firewalld.absent"
fi

ssh_ports=$( { echo "$SV_SESSION_PORT"; { sshd -T 2>/dev/null || true; } | awk '$1 == "port" { print $2 }'; } | sort -un)
if [ -z "$ssh_ports" ]; then
  echo "Could not tell which port SSH uses; firewalld was not changed." >&2
  exit 3
fi
ssh_rules=$(for p in $ssh_ports; do echo "$p/tcp"; done)
extra_rules=$(for r in ${SV_ALLOW:-}; do case $r in */*) echo "$r" ;; *) printf '%s/tcp\n%s/udp\n' "$r" "$r" ;; esac; done)

if ! systemctl is-active --quiet firewalld; then
  # Zones an interface may land in when the service starts: the default
  # zone, zones that name an interface or a source, and the zone
  # NetworkManager gives each active connection.
  offline_zones=$(
    {
      firewall-offline-cmd --get-default-zone
      for z in $(firewall-offline-cmd --get-zones); do
        if [ -n "$(firewall-offline-cmd --zone="$z" --list-interfaces)$(firewall-offline-cmd --zone="$z" --list-sources)" ]; then
          echo "$z"
        fi
      done
      if command -v nmcli >/dev/null 2>&1 && systemctl is-active --quiet NetworkManager; then
        for c in $(nmcli -g UUID connection show --active); do
          nmcli -g connection.zone connection show "$c"
        done
      fi
    } | awk 'NF' | sort -u
  )
  for rule in $ssh_rules; do
    for zone in $offline_zones; do
      firewall-offline-cmd --zone="$zone" --query-port="$rule" >/dev/null 2>&1 \
        || firewall-offline-cmd --zone="$zone" --add-port="$rule" >/dev/null
    done
  done
  echo "SSH is allowed in firewalld's saved zones $(printf '%s' "$offline_zones" | tr '\n' ' '); starting firewalld."
  systemctl enable --now firewalld
  for _ in $(seq 1 30); do
    firewall-cmd --state >/dev/null 2>&1 && break
    sleep 1
  done
  firewall-cmd --state >/dev/null 2>&1 || { echo "firewalld did not start." >&2; exit 4; }
fi

default_zone=$(firewall-cmd --get-default-zone)
if [ "$(firewall-cmd --permanent --zone="$default_zone" --get-target)" = ACCEPT ]; then
  echo "firewalld's default zone $default_zone accepts every connection. Choose another default zone (for example firewall-cmd --set-default-zone=public after allowing SSH there), then run again." >&2
  exit 3
fi
zones=$( { echo "$default_zone"; firewall-cmd --get-active-zones | awk '/^[^[:space:]]/ { print $1 }'; } | sort -u)
saved_zones=" $(firewall-cmd --permanent --get-zones) "

allow() { # zone rule
  if ! firewall-cmd --zone="$1" --query-port="$2" >/dev/null 2>&1; then
    firewall-cmd --zone="$1" --add-port="$2" >/dev/null
  fi
  # A zone that exists only at runtime has nothing to save.
  case $saved_zones in *" $1 "*) ;; *) return 0 ;; esac
  if ! firewall-cmd --permanent --zone="$1" --query-port="$2" >/dev/null 2>&1; then
    firewall-cmd --permanent --zone="$1" --add-port="$2" >/dev/null
  fi
}
# SSH before anything else (plan WF §4).
for rule in $ssh_rules $extra_rules; do
  for zone in $zones; do
    allow "$zone" "$rule"
  done
done
# The unit starts firewalld at boot with the saved rules above.
systemctl enable --now firewalld
for zone in $zones; do
  firewall-cmd --zone="$zone" --list-all
done
