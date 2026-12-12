# Read-only. Up to date when the agent binary with the offered SHA-256 is installed, its
# users, configuration, units and (with Docker) the read-only gate are as apply.sh writes
# them, and the agent is enabled and running. Exit 2, changing nothing, when the uploaded
# binary is missing, is for another machine or does not hash to the offered SHA-256, or
# when the host runs a newer agent and an older one is not allowed.
export LC_ALL=C
bin=/usr/local/bin/senvakara-agent
conf=/etc/senvakara/agent.json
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

# --- What was offered (the same refusals as apply.sh, before anything) -------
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

# --- The installed agent --------------------------------------------------------
if [ ! -f "$bin" ]; then
  echo "The agent is not installed."; exit 10
fi
if [ "$(sha256sum <"$bin" | cut -d ' ' -f 1)" != "$sha" ]; then
  have=$({ "$bin" version 2>/dev/null || true; } | awk 'NR == 1 { sub(/,$/, "", $2); print $2 }')
  if [[ $have =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] && [ "$have" != "$version" ] \
    && [ "$(printf '%s\n%s\n' "$have" "$version" | sort -V | tail -n 1)" = "$have" ] && [ "$force" != 1 ]; then
    echo "This host runs agent $have, newer than the $version this app ships. Nothing was changed; update Senvakara, or turn on \"Allow an older agent\"."
    exit 2
  fi
  echo "Agent ${have:-of an unknown version} is installed; this app ships $version."; exit 10
fi

# --- Users, configuration, units ---------------------------------------------------
if ! getent passwd senvakara-agent >/dev/null || ! getent group senvakara-agent >/dev/null; then
  echo "The senvakara-agent user is missing."; exit 10
fi
groups=" $(id -nG senvakara-agent) "
if getent group systemd-journal >/dev/null && [[ $groups != *" systemd-journal "* ]]; then
  echo "The agent user cannot read the journal yet."; exit 10
fi
if [ -f /etc/debian_version ] && getent group adm >/dev/null && [[ $groups != *" adm "* ]]; then
  echo "The agent user cannot read the log files yet."; exit 10
fi
want_conf=$(printf '{\n  "roles": ["collector"],\n  "sample_interval_secs": %s,\n  "store_cap_mb": %s,\n  "socket_path": "/run/senvakara/agent.sock",\n  "data_dir": "/var/lib/senvakara-agent",\n  "secret_sha256": "%s"\n}' "$interval" "$cap" "$secret")
if [ "$(cat "$conf" 2>/dev/null)" != "$want_conf" ] || [ "$(stat -c '%a %U %G' "$conf" 2>/dev/null || true)" != "640 root senvakara-agent" ]; then
  echo "The agent configuration is not written yet or differs."; exit 10
fi
if [ "$(stat -c '%a %U %G' /var/lib/senvakara-agent 2>/dev/null || true)" != "750 senvakara-agent senvakara-agent" ]; then
  echo "The agent's data folder is missing or has the wrong owner."; exit 10
fi
# True when both files exist and hold the same bytes. Uses sha256sum: cmp is not on a
# minimal Rocky or Fedora.
same_file() {
  [ -f "$1" ] && [ -f "$2" ] && [ "$(sha256sum <"$1")" = "$(sha256sum <"$2")" ]
}
if ! same_file "$SV_MODULE_DIR/agent.service" "$units/senvakara-agent.service"; then
  echo "The agent service is not written yet or differs."; exit 10
fi
if [ -e "$units/senvakara-agent.service.d/senvakara-hub.conf" ]; then
  echo "The agent still starts a hub inside itself, as before ADR-057."; exit 10
fi

want_gate=0
if [ "$gate" = 1 ] && getent group docker >/dev/null; then want_gate=1; fi
if [ "$want_gate" = 1 ]; then
  if ! getent passwd senvakara-gate >/dev/null \
    || ! same_file "$SV_MODULE_DIR/docker-gate.socket" "$units/senvakara-docker-gate.socket" \
    || ! same_file "$SV_MODULE_DIR/docker-gate.service" "$units/senvakara-docker-gate@.service"; then
    echo "The read-only Docker gate is not set up yet."; exit 10
  fi
  if ! systemctl is-enabled --quiet senvakara-docker-gate.socket || ! systemctl is-active --quiet senvakara-docker-gate.socket; then
    echo "The Docker gate socket is not enabled and listening."; exit 10
  fi
elif [ -e "$units/senvakara-docker-gate.socket" ] || getent passwd senvakara-gate >/dev/null; then
  echo "The Docker gate is installed but not wanted."; exit 10
fi

if [ -n "$user" ] && [ "$user" != root ] && getent passwd "$user" >/dev/null; then
  member=0
  [[ " $(id -nG "$user") " == *" senvakara-agent "* ]] && member=1
  if [ "$add_user" = 1 ] && [ "$member" = 0 ]; then
    echo "$user is not in the senvakara-agent group yet."; exit 10
  fi
  if [ "$add_user" = 0 ] && [ "$member" = 1 ]; then
    echo "$user is still in the senvakara-agent group."; exit 10
  fi
fi

if ! systemctl is-enabled --quiet senvakara-agent || ! systemctl is-active --quiet senvakara-agent; then
  echo "The agent service is not enabled and running."; exit 10
fi
echo "Agent $version is installed and running."
