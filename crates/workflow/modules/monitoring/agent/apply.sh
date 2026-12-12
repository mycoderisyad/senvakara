# Installs or updates the Senvakara monitoring agent from the binary uploaded with this
# run, after checking it hashes to the SHA-256 this app ships. Every refusal comes before
# the first change. The binary is copied into a root-owned file first and only that copy is
# hashed again, run and installed, so the uploaded file cannot be swapped in between.
# Downloads nothing. Writes only what differs, so a second run changes nothing.
export LC_ALL=C
bin=/usr/local/bin/senvakara-agent
staged=/usr/local/bin/.senvakara-agent.new
conf=/etc/senvakara/agent.json
data=/var/lib/senvakara-agent
socket=/run/senvakara/agent.sock
units=/etc/systemd/system
offered="${SV_MODULE_DIR:-}/senvakara-agent"
sha="${SV_AGENT_SHA256:-}"
version="${SV_AGENT_VERSION:-}"
secret="${SV_SECRET_SHA256:-}"
interval="${SV_SAMPLE_INTERVAL_SECS:-}"
cap="${SV_STORE_CAP_MB:-}"
gate="${SV_DOCKER_GATE:-1}"
add_user="${SV_ADD_SESSION_USER:-1}"
force="${SV_FORCE_DOWNGRADE:-0}"
user="${SV_SESSION_USER:-}"

# --- What was offered (the same refusals as check.sh) ----------------------------
[[ $sha =~ ^[0-9a-f]{64}$ ]] || { echo "The agent SHA-256 is not 64 lowercase hex characters."; exit 2; }
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "The agent version is not like 0.5.0."; exit 2; }
[[ $secret =~ ^[0-9a-f]{64}$ ]] || { echo "The write secret hash is not 64 lowercase hex characters."; exit 2; }
case $interval in 5 | 10 | 15 | 20 | 30 | 60) ;; *) echo "The sample interval must be 5, 10, 15, 20, 30 or 60 seconds."; exit 2 ;; esac
if ! [[ $cap =~ ^[0-9]{1,5}$ ]] || [ "$cap" -lt 16 ] || [ "$cap" -gt 65536 ]; then
  echo "The store cap must be 16 to 65536 MiB."; exit 2
fi
for flag in "$gate" "$add_user" "$force"; do
  case $flag in 0 | 1) ;; *) echo "A switch setting is not on or off."; exit 2 ;; esac
done
case $(uname -m) in
  x86_64) machine=3e00 ;;
  aarch64) machine=b700 ;;
  *) echo "The agent ships for x86_64 and aarch64 only, not $(uname -m)."; exit 2 ;;
esac
[ -d /run/systemd/system ] || { echo "The agent runs as a systemd service, and systemd is not running here."; exit 2; }
if [ -z "${SV_MODULE_DIR:-}" ] || [ ! -f "$offered" ]; then
  echo "The agent binary was not uploaded with this run. Nothing was installed."; exit 2
fi
# ELF magic, then e_machine (little-endian) at offset 18: 0x3e x86-64, 0xb7 AArch64.
if [ "$(od -An -tx1 -N4 "$offered" | tr -d ' \n')" != 7f454c46 ] \
  || [ "$(od -An -tx1 -j18 -N2 "$offered" | tr -d ' \n')" != "$machine" ]; then
  echo "The uploaded agent is not a Linux program for $(uname -m). Nothing was installed."; exit 2
fi
got=$(sha256sum <"$offered" | cut -d ' ' -f 1)
if [ "$got" != "$sha" ]; then
  echo "The uploaded agent has SHA-256 $got, not the $sha this app ships. Nothing was installed."; exit 2
fi
if [ -n "$user" ] && ! [[ $user =~ ^[a-z_][a-z0-9_-]{0,31}$ ]]; then
  echo "The session user name is not one this script handles."; exit 2
fi
for f in agent.service docker-gate.socket docker-gate.service; do
  [ -f "$SV_MODULE_DIR/$f" ] || { echo "The module file $f was not uploaded. Nothing was installed."; exit 2; }
done
new_binary=1
if [ -f "$bin" ] && [ "$(sha256sum <"$bin" | cut -d ' ' -f 1)" = "$sha" ]; then
  new_binary=0
elif [ -f "$bin" ]; then
  have=$({ "$bin" version 2>/dev/null || true; } | awk 'NR == 1 { sub(/,$/, "", $2); print $2 }')
  if [[ $have =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] && [ "$have" != "$version" ] \
    && [ "$(printf '%s\n%s\n' "$have" "$version" | sort -V | tail -n 1)" = "$have" ] && [ "$force" != 1 ]; then
    echo "This host runs agent $have, newer than the $version this app ships. Nothing was changed; update Senvakara, or turn on \"Allow an older agent\"."
    exit 2
  fi
fi
nologin=
for n in /usr/sbin/nologin /sbin/nologin /usr/bin/nologin; do
  if [ -x "$n" ]; then nologin=$n; break; fi
done
[ -n "$nologin" ] || { echo "nologin was not found, so no service account can be made. Nothing was installed."; exit 2; }

restart=0
changed=0

# --- The binary: a root-owned copy, hashed again and run before it replaces anything --
if [ "$new_binary" = 1 ]; then
  rm -f "$staged"
  install -m 0755 -o root -g root "$offered" "$staged"
  if [ "$(sha256sum <"$staged" | cut -d ' ' -f 1)" != "$sha" ]; then
    rm -f "$staged"
    echo "The agent changed while it was being copied. Nothing was installed."; exit 2
  fi
fi

# --- Users -----------------------------------------------------------------------
if ! getent group senvakara-agent >/dev/null; then
  groupadd --system senvakara-agent; changed=1
fi
if ! getent passwd senvakara-agent >/dev/null; then
  useradd --system --gid senvakara-agent --no-create-home --home-dir "$data" \
    --shell "$nologin" --comment "Senvakara monitoring agent" senvakara-agent
  changed=1
fi
groups=" $(id -nG senvakara-agent) "
if getent group systemd-journal >/dev/null && [[ $groups != *" systemd-journal "* ]]; then
  usermod -a -G systemd-journal senvakara-agent; restart=1; changed=1
fi
# Debian and Ubuntu keep auth.log and syslog readable by adm; the RHEL family keeps them root-only.
if [ -f /etc/debian_version ] && getent group adm >/dev/null && [[ $groups != *" adm "* ]]; then
  usermod -a -G adm senvakara-agent; restart=1; changed=1
fi

# --- Configuration and data ----------------------------------------------------------
install -d -m 0755 /etc/senvakara
render_config() {
  printf '{\n  "roles": ["collector"],\n  "sample_interval_secs": %s,\n  "store_cap_mb": %s,\n' "$interval" "$cap"
  printf '  "socket_path": "%s",\n  "data_dir": "%s",\n  "secret_sha256": "%s"\n}\n' "$socket" "$data" "$secret"
}
if [ "$(cat "$conf" 2>/dev/null || true)" != "$(render_config)" ]; then
  tmp=$(mktemp /etc/senvakara/.agent.json.XXXXXX)
  render_config >"$tmp"
  chown root:senvakara-agent "$tmp"
  chmod 0640 "$tmp"
  mv -f "$tmp" "$conf"
  restart=1; changed=1
elif [ "$(stat -c '%a %U %G' "$conf")" != "640 root senvakara-agent" ]; then
  chown root:senvakara-agent "$conf"
  chmod 0640 "$conf"
  changed=1
fi
if [ "$(stat -c '%a %U %G' "$data" 2>/dev/null || true)" != "750 senvakara-agent senvakara-agent" ]; then
  install -d -o senvakara-agent -g senvakara-agent -m 0750 "$data"
  # Data kept from an earlier install belongs to root or to the old account's uid.
  chown -R senvakara-agent:senvakara-agent "$data"
  changed=1
fi

# --- Install the binary --------------------------------------------------------------
if [ "$new_binary" = 1 ]; then
  ran=$(runuser -u senvakara-agent -- "$staged" version 2>&1 | head -n 1 || true)
  if [ "$(awk '{ sub(/,$/, "", $2); print $2 }' <<<"$ran")" != "$version" ]; then
    rm -f "$staged"
    echo "The agent did not report version $version (it said: ${ran:-nothing}). The installed agent was left as it was."
    exit 1
  fi
  mv -f "$staged" "$bin"
  restart=1; changed=1
  echo "Installed agent $version (SHA-256 $sha)."
fi

# --- Units -------------------------------------------------------------------------
reload=0
# True when both files exist and hold the same bytes. Uses sha256sum: cmp is not on a
# minimal Rocky or Fedora.
same_file() {
  [ -f "$1" ] && [ -f "$2" ] && [ "$(sha256sum <"$1")" = "$(sha256sum <"$2")" ]
}
put_unit() { # module file, installed name
  if ! same_file "$SV_MODULE_DIR/$1" "$units/$2"; then
    install -m 0644 -o root -g root "$SV_MODULE_DIR/$1" "$units/$2"
    reload=1; changed=1
    return 0
  fi
  return 1
}
# A hub from before ADR-057 ran inside the agent from this drop-in. The agent no longer runs
# one, so the drop-in goes; its proxy sites go first, while the agent still holds the intake
# port, so no public traffic reaches whoever binds the port next. monitoring.hub starts the
# hub again as its own service and moves its data.
old_hub=$units/senvakara-agent.service.d/senvakara-hub.conf
if [ -e "$old_hub" ]; then
  for proxy in caddy nginx; do
    site=/etc/caddy/conf.d/senvakara-hub.caddy
    if [ "$proxy" = nginx ]; then site=/etc/nginx/conf.d/senvakara-hub.conf; fi
    [ -e "$site" ] || continue
    rm -f "$site"
    if systemctl is-active --quiet "$proxy"; then
      systemctl reload "$proxy" || echo "$proxy did not reload; its own check says why."
    fi
  done
  rm -f "$old_hub"
  rmdir "$units/senvakara-agent.service.d" 2>/dev/null || true
  reload=1; restart=1; changed=1
  echo "The hub ran inside the agent; it is stopped and its proxy sites are down until monitoring.hub runs it as its own service. Its data stays in $data/hub.db until then."
fi
put_unit agent.service senvakara-agent.service && restart=1

want_gate=0
if [ "$gate" = 1 ] && getent group docker >/dev/null; then want_gate=1; fi
gate_changed=0
if [ "$want_gate" = 1 ]; then
  if ! getent group senvakara-gate >/dev/null; then
    groupadd --system senvakara-gate; changed=1
  fi
  if ! getent passwd senvakara-gate >/dev/null; then
    useradd --system --gid senvakara-gate --no-create-home --home-dir / \
      --shell "$nologin" --comment "Senvakara read-only Docker gate" senvakara-gate
    changed=1
  fi
  put_unit docker-gate.socket senvakara-docker-gate.socket && gate_changed=1
  put_unit docker-gate.service senvakara-docker-gate@.service || true
elif [ -e "$units/senvakara-docker-gate.socket" ] || getent passwd senvakara-gate >/dev/null; then
  systemctl disable --now senvakara-docker-gate.socket 2>/dev/null || true
  systemctl stop 'senvakara-docker-gate@*.service' 2>/dev/null || true
  rm -f "$units/senvakara-docker-gate.socket" "$units/senvakara-docker-gate@.service"
  getent passwd senvakara-gate >/dev/null && userdel senvakara-gate
  getent group senvakara-gate >/dev/null && groupdel senvakara-gate
  reload=1; changed=1
  if [ "$gate" = 1 ]; then
    echo "Docker is not installed, so the Docker gate was removed."
  else
    echo "The Docker gate was removed."
  fi
fi
[ "$reload" = 1 ] && systemctl daemon-reload

# --- The signed-in account -----------------------------------------------------------
if [ -n "$user" ] && [ "$user" != root ] && getent passwd "$user" >/dev/null; then
  member=0
  [[ " $(id -nG "$user") " == *" senvakara-agent "* ]] && member=1
  if [ "$add_user" = 1 ] && [ "$member" = 0 ]; then
    usermod -a -G senvakara-agent "$user"; changed=1
    echo "$user is now in the senvakara-agent group; it takes effect at the next sign-in."
  elif [ "$add_user" = 0 ] && [ "$member" = 1 ]; then
    gpasswd -d "$user" senvakara-agent >/dev/null; changed=1
    echo "$user was taken out of the senvakara-agent group."
  fi
fi

# --- Start ---------------------------------------------------------------------------
if ! systemctl is-enabled --quiet senvakara-agent; then
  systemctl enable --quiet senvakara-agent; changed=1
fi
if [ "$restart" = 1 ] || ! systemctl is-active --quiet senvakara-agent; then
  systemctl restart senvakara-agent; changed=1
fi
if [ "$want_gate" = 1 ]; then
  if ! systemctl is-enabled --quiet senvakara-docker-gate.socket; then
    systemctl enable --quiet senvakara-docker-gate.socket; changed=1
  fi
  if [ "$gate_changed" = 1 ] && systemctl is-active --quiet senvakara-docker-gate.socket; then
    systemctl restart senvakara-docker-gate.socket
  elif ! systemctl is-active --quiet senvakara-docker-gate.socket; then
    systemctl start senvakara-docker-gate.socket; changed=1
  fi
fi

for _ in $(seq 1 30); do
  [ -S "$socket" ] && break
  systemctl is-failed --quiet senvakara-agent && break
  sleep 1
done
if [ ! -S "$socket" ]; then
  echo "The agent did not open $socket within 30 seconds. Its last log lines:"
  journalctl -u senvakara-agent -n 20 --no-pager -q 2>/dev/null || true
  exit 1
fi
if [ "$changed" = 0 ]; then
  echo "Agent $version was already installed and running; nothing changed."
else
  echo "Agent $version is running; it answers on $socket for the senvakara-agent group."
fi
