#!/bin/bash
# MON-SPIKE-03: SELinux view on Fedora. Run as root. Read-only apart from
# short transient units (systemd-run --wait, gone when they exit) and, for the
# confined-domain attempt, the AVC records that the attempt itself produces.
set -u
export LC_ALL=C
scrub() { sed -E 's/[0-9a-f]{64}/<id>/g; s#/home/[^/ ]+#/home/<user>#g'; }
exec > >(scrub) 2>&1
J=$(getent group systemd-journal | cut -d: -f3)
run() { systemd-run --quiet --wait --pipe --collect -p User=nobody -p Group=nobody "$@" < /dev/null; }

echo "## transient unit as nobody, no extra groups"
run /usr/bin/id -Z
echo "journal lines: $(run journalctl -o json -n 100 --no-pager 2>/dev/null | wc -l)"
echo "## transient unit as nobody + systemd-journal (gid $J)"
run -p SupplementaryGroups=systemd-journal /usr/bin/id
echo "journal lines: $(run -p SupplementaryGroups=systemd-journal journalctl -o json -n 100 --no-pager 2>/dev/null | wc -l)"
echo "journal uids: $(run -p SupplementaryGroups=systemd-journal journalctl -o json -n 500 --no-pager 2>/dev/null | grep -o '"_UID":"[0-9]*"' | sort -u | wc -l)"
CG=$(cat /proc/$(docker inspect -f '{{.State.Pid}}' "$(docker ps -q --no-trunc | head -1)")/cgroup | sed -n 's/^0:://p')
echo "container cgroup cpu.stat via unit: $(run cat /sys/fs/cgroup$CG/cpu.stat 2>&1 | head -1 | cut -c1-40)"
echo "/proc/pressure/cpu via unit: $(run cat /proc/pressure/cpu 2>&1 | head -1 | cut -c1-20)"
echo "unit cgroup paths: $(systemctl show -p ControlGroup --value sshd.service) $(systemctl show -p ControlGroup --value docker.service)"

echo "## pending security updates via a unit with a state dir (dnf, cache only)"
run -p StateDirectory=mon03probe -p Environment=HOME=/var/lib/mon03probe \
	/bin/sh -c 'dnf -q --cacheonly check-upgrade --security >/dev/null 2>&1; echo "dnf check-upgrade --security exit=$?"; dnf -q --cacheonly updateinfo list --security 2>/dev/null | wc -l'
rm -rf /var/lib/mon03probe /var/lib/private/mon03probe

echo "## confined-domain attempt (expected to fail without a policy module)"
run -p SELinuxContext=system_u:system_r:syslogd_t:s0 /usr/bin/id -Z; echo "exit=$?"
sleep 1
echo "## AVC denials in the last minutes"
ausearch -m avc -ts recent 2>&1 | grep -oE 'avc: +denied +\{[^}]*\} for .*comm="[^"]*"|scontext=[^ ]+ tcontext=[^ ]+ tclass=[^ ]+' | sed -E 's/ (ino|pid|dev)=[^ ]+//g; s/(name|path)="[^"]*"/\1="<n>"/g' | sort | uniq -c | head -20
