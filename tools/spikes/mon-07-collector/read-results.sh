#!/usr/bin/env bash
# One command that prints everything the MON-SPIKE-07 record needs, read from ubuntu-empty.
# Usage: tools/spikes/mon-07-collector/read-results.sh        (from anywhere; needs OpenSSH and hosts.local)
# Does not change anything on the host. All "per day" values are derived (formulas in the labels).
set -uo pipefail
cd "$(dirname "$0")"
source ./host.sh

rssh 'bash -s' <<'REMOTE'
U=senvakara-spike.service
D=/var/lib/senvakara-spike
now=$(date +%s)
echo "=== host ==="
echo "now_utc=$(date -u +%FT%TZ)  kernel=$(uname -r)  $(. /etc/os-release; echo "$PRETTY_NAME")"
echo "host_uptime=$(uptime -p)  load: $(cat /proc/loadavg)"
free -m | sed -n '1,3p'
df -h / | tail -1
echo "docker_scopes_now=$(ls /sys/fs/cgroup/system.slice | grep -c '^docker-.*\.scope$')  services_now=$(ls /sys/fs/cgroup/system.slice | grep -c '\.service$')"
echo
echo "=== unit ($U) ==="
systemctl is-active $U
systemctl show -p ActiveEnterTimestamp -p NRestarts -p MainPID -p Result $U
start=$(date -d "$(systemctl show -p ActiveEnterTimestamp --value $U)" +%s 2>/dev/null || echo 0)
run=$((now - start))
echo "unit_running_seconds=$run  (= $(awk -v s=$run 'BEGIN{printf "%.2f", s/3600}') h)   [window start = ActiveEnterTimestamp of the last start]"
systemctl show -p MemoryCurrent -p MemoryPeak -p MemorySwapPeak -p CPUUsageNSec -p IOReadBytes -p IOWriteBytes -p TasksCurrent $U
cpu=$(systemctl show -p CPUUsageNSec --value $U)
awk -v c="$cpu" -v r="$run" 'BEGIN{ if (r>0) printf "unit_cpu_percent_of_one_core_avg=%.3f   (CPUUsageNSec / 1e9 / unit_running_seconds * 100; includes the journalctl child)\n", c/1e9/r*100 }'
echo
echo "=== store (collector report, run as the service user) ==="
runuser -u senvakara-spike -- /opt/senvakara-spike/collector report --dir $D
echo
echo "=== files ==="
ls -l $D
du -sb $D | awk '{print "data_dir_bytes=" $1}'
echo
echo "=== recent log of the unit (last 5 lines) ==="
journalctl -u $U --no-pager -n 5 -o cat
REMOTE
