#!/usr/bin/env bash
# Installs (or replaces) the spike collector on ubuntu-empty as a systemd unit and (re)starts it.
# Usage: deploy.sh [binary] [extra collector args, e.g. --runtime tokio]
# The unit start time is the start of the 24 h window (printed at the end).
set -euo pipefail
cd "$(dirname "$0")"
source ./host.sh
BIN="${1:-out/collector-x86_64}"; shift || true
EXTRA="$*"
rssh 'id -u senvakara-spike >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin -G systemd-journal senvakara-spike
mkdir -p /opt/senvakara-spike /var/lib/senvakara-spike && chown senvakara-spike:senvakara-spike /var/lib/senvakara-spike && chmod 0750 /var/lib/senvakara-spike'
rscp "$BIN" "$H_USER@$H_ADDR:/opt/senvakara-spike/collector.new"
rssh "cat > /etc/systemd/system/senvakara-spike.service" <<UNIT
[Unit]
Description=Senvakara MON-SPIKE-07 prototype collector (throw-away)
After=network.target

[Service]
User=senvakara-spike
Group=senvakara-spike
SupplementaryGroups=systemd-journal
ExecStart=/opt/senvakara-spike/collector run --dir /var/lib/senvakara-spike --schema packed $EXTRA
Restart=on-failure
RestartSec=5
MemoryAccounting=yes
CPUAccounting=yes
IOAccounting=yes
TasksAccounting=yes
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths=/var/lib/senvakara-spike
ProtectHome=yes
PrivateTmp=yes

[Install]
WantedBy=multi-user.target
UNIT
rssh 'chmod 0755 /opt/senvakara-spike/collector.new && mv /opt/senvakara-spike/collector.new /opt/senvakara-spike/collector && systemctl daemon-reload && systemctl enable senvakara-spike.service >/dev/null 2>&1; systemctl restart senvakara-spike.service; sleep 2; systemctl is-active senvakara-spike.service; systemctl show -p ActiveEnterTimestamp,MainPID senvakara-spike.service; date -u +"now_utc=%Y-%m-%dT%H:%M:%SZ"'
