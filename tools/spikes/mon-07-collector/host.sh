#!/usr/bin/env bash
# Sourced by deploy.sh and read-results.sh. Reads the host from the git-ignored
# tools/spikes/hosts.local (name | address | port | user | auth) and defines `rssh`/`rscp`.
HOST_NAME="${HOST_NAME:-ubuntu-empty}"
SPIKES="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ROOT="$(cd "$SPIKES/../.." && pwd)"
line="$(grep -E "^${HOST_NAME}[[:space:]]*\|" "$SPIKES/hosts.local" | head -1)"
[ -n "$line" ] || { echo "host $HOST_NAME not in hosts.local" >&2; return 1 2>/dev/null || exit 1; }
IFS='|' read -r _n H_ADDR H_PORT H_USER H_AUTH <<<"$line"
H_ADDR="$(echo "$H_ADDR" | xargs)"; H_PORT="$(echo "$H_PORT" | xargs)"; H_USER="$(echo "$H_USER" | xargs)"
H_KEY="$(echo "$H_AUTH" | sed -E 's/^[[:space:]]*key:[[:space:]]*//; s/[[:space:]]{2,}.*$//')"
H_KEY="$(cygpath -u "$H_KEY" 2>/dev/null || echo "$H_KEY")"
SSH_OPTS=(-o "UserKnownHostsFile=$ROOT/target/mon-hosts/known_hosts" -o StrictHostKeyChecking=yes -o BatchMode=yes -o ConnectTimeout=20 -i "$H_KEY" -p "$H_PORT")
rssh() { ssh "${SSH_OPTS[@]}" "$H_USER@$H_ADDR" "$@"; }
rscp() { scp "${SSH_OPTS[@]/-p/-P}" "$@"; }
