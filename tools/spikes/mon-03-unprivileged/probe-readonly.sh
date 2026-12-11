#!/bin/bash
# MON-SPIKE-03: what an unprivileged user can read. Run as root (directly or
# through sudo). Read-only: creates no user, group, file or unit, changes no
# configuration, and runs only read-only docker API GETs.
#
# Every check runs as uid/gid 65534 (nobody) through setpriv, with a chosen set
# of supplementary groups, so group memberships are simulated without creating
# an account. It prints metadata only: modes, owners, ACLs, counts, exit codes.
# Log lines, container environments and container names are never printed;
# 64-hex container ids are replaced by <id>.
#
# Usage: probe-readonly.sh            (all identities)
set -u
export LC_ALL=C

scrub() { sed -E 's/[0-9a-f]{64}/<id>/g; s/\b[0-9a-f]{12}\b/<id12>/g; s#/home/[^/ ]+#/home/<user>#g'; }
exec > >(scrub) 2>&1
gid_of() { getent group "$1" | cut -d: -f3; }

# as <label> <cmd...>: run as nobody with the supplementary groups of <label>.
GROUPS_bare=""
GROUPS_journal="$(gid_of systemd-journal)"
GROUPS_adm="$(gid_of adm)"
GROUPS_wheel="$(gid_of wheel)"
GROUPS_docker="$(gid_of docker)"
as() {
	local label=$1; shift
	local var="GROUPS_$label" g
	g=${!var}
	if [ -z "$g" ]; then
		setpriv --reuid=65534 --regid=65534 --clear-groups \
			-- env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/nonexistent "$@"
	else
		setpriv --reuid=65534 --regid=65534 --groups "$g" \
			-- env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/nonexistent "$@"
	fi
}

# acl <path>: the POSIX ACL as getfacl would show it (named entries only).
acl() {
	python3 - "$1" <<'PY' 2>/dev/null
import os, struct, sys, grp, pwd
p = sys.argv[1]
out = []
for attr, kind in (("system.posix_acl_access", ""), ("system.posix_acl_default", "default:")):
    try:
        b = os.getxattr(p, attr)
    except OSError:
        continue
    for i in range(4, len(b), 8):
        tag, perm, qid = struct.unpack("<HHI", b[i:i + 8])
        r = ("r" if perm & 4 else "-") + ("w" if perm & 2 else "-") + ("x" if perm & 1 else "-")
        if tag == 2:
            out.append(f"{kind}user:{pwd.getpwuid(qid).pw_name}:{r}")
        elif tag == 8:
            out.append(f"{kind}group:{grp.getgrgid(qid).gr_name}:{r}")
        elif tag == 16:
            out.append(f"{kind}mask::{r}")
print(",".join(out) if out else "-")
PY
}

meta() { # meta <path>: owner group mode [acl] [selinux]
	local p=$1
	[ -e "$p" ] || { echo "absent"; return; }
	local m
	m=$(stat -c '%U:%G %a' "$p")
	local a; a=$(acl "$p")
	[ -n "$a" ] && [ "$a" != "-" ] && m="$m acl=$a"
	if command -v getenforce >/dev/null 2>&1; then m="$m ctx=$(stat -c %C "$p" 2>/dev/null)"; fi
	echo "$m"
}

readable() { # readable <label> <path>: yes/no (for a directory: listable)
	if [ -d "$2" ]; then as "$1" ls "$2" >/dev/null 2>&1 && echo yes || echo no
	else as "$1" head -c 0 "$2" >/dev/null 2>&1 && echo yes || echo no; fi
}

IDS="bare journal adm"
[ -n "$GROUPS_wheel" ] && IDS="$IDS wheel"

echo "## host"
. /etc/os-release; echo "os=$PRETTY_NAME kernel=$(uname -r) $(systemctl --version | head -1)"
echo "groups: systemd-journal=$GROUPS_journal adm=$GROUPS_adm wheel=${GROUPS_wheel:--} docker=${GROUPS_docker:--}"
echo "probe caps as nobody: $(as bare grep CapEff /proc/self/status)"
command -v getenforce >/dev/null && echo "selinux=$(getenforce) probe_ctx=$(as bare id -Z 2>/dev/null)"
echo "proc mount: $(findmnt -no OPTIONS /proc)"
echo "cgroup fs: $(stat -fc %T /sys/fs/cgroup)"
echo "journald storage: $(ls -d /var/log/journal/*/ 2>/dev/null | wc -l) persistent machine dir(s); /run/log/journal: $(ls /run/log/journal 2>/dev/null | wc -l)"
echo "/var/log/journal: $(meta /var/log/journal)"
J=$(ls -d /var/log/journal/*/ 2>/dev/null | head -1)
[ -n "$J" ] && echo "/var/log/journal/<machine>: $(meta "$J")" && echo "system.journal: $(meta "$J/system.journal")"
U=$(ls "$J" 2>/dev/null | grep -m1 '^user-')
[ -n "$U" ] && echo "user-<uid>.journal: $(meta "$J/$U")"
ls /etc/rsyslog.d >/dev/null 2>&1 && echo "rsyslog: $(systemctl is-active rsyslog 2>/dev/null) FileGroup=$(grep -h '^\$FileGroup' /etc/rsyslog.conf /etc/rsyslog.d/*.conf 2>/dev/null | head -1)"

echo
echo "## journal (journalctl -o json -n 500), per identity"
for id in $IDS; do
	n=$(as $id journalctl -o json -n 500 --no-pager 2>/dev/null | wc -l)
	uids=$(as $id journalctl -o json -n 500 --no-pager 2>/dev/null | grep -o '"_UID":"[0-9]*"' | sort -u | wc -l)
	root=$(as $id journalctl -o json -n 500 --no-pager 2>/dev/null | grep -c '"_UID":"0"')
	ssh=$(as $id journalctl -o json -n 50 --no-pager SYSLOG_IDENTIFIER=sshd SYSLOG_IDENTIFIER=sshd-session 2>/dev/null | wc -l)
	sudo=$(as $id journalctl -o json -n 50 --no-pager SYSLOG_IDENTIFIER=sudo 2>/dev/null | wc -l)
	cname=$(as $id journalctl -o json -n 2000 --no-pager 2>/dev/null | grep -c '"CONTAINER_NAME"')
	cur=$(as $id journalctl -n 1 -q --show-cursor --no-pager 2>/dev/null | sed -n 's/^-- cursor: //p')
	if [ -n "$cur" ]; then as $id journalctl -q --no-pager --after-cursor "$cur" >/dev/null 2>&1; cr=$?; else cr=none; fi
	warn=$(as $id journalctl -n 1 --no-pager 2>&1 >/dev/null | head -1 | cut -c1-90)
	echo "$id: entries=$n distinct_uids=$uids uid0_entries=$root sshd_entries=$ssh sudo_entries=$sudo container_name_entries(last2000)=$cname after_cursor_exit=$cr warn='$warn'"
done

echo
echo "## files: meta | readable by identity"
FILES="/var/log/auth.log /var/log/secure /var/log/syslog /var/log/messages /var/log/audit/audit.log
/var/log/nginx /var/log/nginx/access.log /var/log/nginx/error.log /var/log/httpd /var/log/caddy
/var/log/fail2ban.log /var/run/fail2ban/fail2ban.sock /etc/passwd /etc/group /etc/shadow
/root/.ssh/authorized_keys /home /etc/letsencrypt/live /etc/letsencrypt/archive /var/lib/caddy
/run/docker.sock /var/run/docker.sock /run/docker /var/lib/docker /var/lib/docker/containers
/run/containerd /run/containerd/containerd.sock /etc/ssh/sshd_config"
for h in /home/*/.ssh/authorized_keys; do [ -e "$h" ] && FILES="$FILES $h"; done
for f in $FILES; do
	[ -e "$f" ] || { echo "$f: absent"; continue; }
	r=""; for id in $IDS; do r="$r $id=$(readable $id "$f")"; done
	echo "$f: $(meta "$f") |$r"
done
for f in /etc/logrotate.d/nginx /etc/logrotate.d/rsyslog /etc/logrotate.d/fail2ban /etc/logrotate.d/caddy /etc/logrotate.d/httpd; do
	[ -e "$f" ] && echo "$f create: $(grep -h -E '^\s*(create|su)\b' "$f" | tr -s ' \t' ' ' | tr '\n' ';')"
done

echo
echo "## /proc and host metrics, as bare"
for f in /proc/stat /proc/meminfo /proc/loadavg /proc/diskstats /proc/net/dev /proc/pressure/cpu /proc/pressure/memory /proc/pressure/io; do
	echo "$f: $(readable bare $f)"
done
echo "statvfs / as bare: $(as bare df -P / >/dev/null 2>&1 && echo yes || echo no)"
SSHD=$(systemctl show -p MainPID --value ssh.service 2>/dev/null); [ "${SSHD:-0}" = 0 ] && SSHD=$(systemctl show -p MainPID --value sshd.service)
DOCKERD=$(systemctl show -p MainPID --value docker.service 2>/dev/null)
for p in "$SSHD:sshd(root)" "$DOCKERD:dockerd(root)"; do
	pid=${p%%:*}; name=${p#*:}; [ -n "$pid" ] && [ "$pid" != 0 ] || continue
	r=""
	for f in stat status cmdline io environ; do r="$r $f=$(as bare head -c 0 /proc/$pid/$f >/dev/null 2>&1 && echo y || echo n)"; done
	r="$r exe=$(as bare readlink /proc/$pid/exe >/dev/null 2>&1 && echo y || echo n) fd=$(as bare ls /proc/$pid/fd >/dev/null 2>&1 && echo y || echo n)"
	echo "/proc/<pid> of $name:$r"
done
tot=$(ss -ltnH | wc -l); rootp=$(ss -ltnpH | grep -c 'users:')
for id in bare; do echo "ss -ltnp: listeners=$tot with_process(root)=$rootp with_process($id)=$(as $id ss -ltnpH 2>/dev/null | grep -c 'users:')"; done

echo
echo "## cgroups"
UNIT=ssh.service; [ -d /sys/fs/cgroup/system.slice/$UNIT ] || UNIT=sshd.service
echo "unit cgroup: /sys/fs/cgroup/system.slice/$UNIT exists=$([ -d /sys/fs/cgroup/system.slice/$UNIT ] && echo y || echo n); systemctl ControlGroup=$(systemctl show -p ControlGroup --value $UNIT)"
CF="cpu.stat memory.current memory.stat io.stat pids.current memory.events cpu.pressure memory.pressure io.pressure"
cg_row() { local d=$1 r=""; for f in $CF; do if [ -e "$d/$f" ]; then r="$r $f=$(readable bare "$d/$f")"; else r="$r $f=absent"; fi; done; echo "$r"; }
echo "unit files as bare:$(cg_row /sys/fs/cgroup/system.slice/$UNIT)"
echo "unit dir: $(meta /sys/fs/cgroup/system.slice/$UNIT) cpu.stat: $(meta /sys/fs/cgroup/system.slice/$UNIT/cpu.stat)"
if command -v docker >/dev/null && docker info >/dev/null 2>&1; then
	echo "docker: $(docker info --format 'version={{.ServerVersion}} cgroupdriver={{.CgroupDriver}} cgroupv={{.CgroupVersion}} logdriver={{.LoggingDriver}} running={{.ContainersRunning}} rootless={{range .SecurityOptions}}{{.}};{{end}}')"
	CID=$(docker ps -q --no-trunc | head -1)
	if [ -n "$CID" ]; then
		CPID=$(docker inspect -f '{{.State.Pid}}' "$CID")
		echo "container /proc/<pid>/cgroup: $(cat /proc/$CPID/cgroup | scrub)"
		CG=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/$CPID/cgroup)
		echo "container files as bare:$(cg_row "$CG")"
		echo "container cgroup dir: $(meta "$CG")"
		echo "cgroup dir listing of system.slice as bare: $(as bare ls /sys/fs/cgroup/system.slice 2>/dev/null | grep -c '^docker-.*\.scope$') docker scopes visible"
		echo "xattrs on scope dir: $(python3 -c 'import os,sys; print(os.listxattr(sys.argv[1]))' "$CG" 2>&1)"
		SCOPE=$(basename "$CG")
		echo "systemctl show $SCOPE as bare: $(as bare systemctl show -p Description -p Slice -p MainPID "$SCOPE" 2>&1 | tr '\n' ' ' | scrub)"
		echo "/proc/<container pid> as bare: environ=$(as bare head -c 0 /proc/$CPID/environ >/dev/null 2>&1 && echo y || echo n) cmdline=$(as bare head -c 0 /proc/$CPID/cmdline >/dev/null 2>&1 && echo y || echo n) comm=$(as bare cat /proc/$CPID/comm >/dev/null 2>&1 && echo y || echo n)"
		D=/var/lib/docker/containers/$CID
		for f in "$D" "$D/config.v2.json" "$D/hostconfig.json" "$D/$CID-json.log" "$D/hostname" "$D/resolv.conf"; do
			echo "$(echo "$f" | scrub): $(meta "$f" | scrub) size=$(stat -c %s "$f" 2>/dev/null) bare=$(readable bare "$f")"
		done
		echo "logdriver of first container: $(docker inspect -f '{{.HostConfig.LogConfig.Type}}' "$CID")"
		echo "run dirs: /run/docker/containerd: $(meta /run/docker/containerd) /run/containerd/io.containerd.runtime.v2.task: $(meta /run/containerd/io.containerd.runtime.v2.task)"
		echo "names under /run (as bare, files whose name holds the id): $(as bare find /run -maxdepth 4 -name "*${CID:0:12}*" 2>/dev/null | wc -l)"
	fi
	for id in bare journal adm docker; do
		code=$(as $id curl -s -o /dev/null -w '%{http_code}' --unix-socket /run/docker.sock http://d/_ping 2>/dev/null)
		size=$(as $id curl -s --unix-socket /run/docker.sock http://d/containers/json 2>/dev/null | wc -c)
		echo "docker socket as $id: _ping=$code containers_json_bytes=$size"
	done
fi

echo
echo "## fail2ban-client"
if command -v fail2ban-client >/dev/null; then
	for id in bare adm; do echo "$id: $(as $id fail2ban-client status 2>&1 | head -1 | cut -c1-100)"; done
	echo "root fields: $(fail2ban-client status 2>&1 | sed -E 's/:.*$//; s/^[|`-]+ *//' | tr '\n' ';')"
	J1=$(fail2ban-client status 2>/dev/null | sed -n 's/.*Jail list:\s*//p' | cut -d, -f1 | tr -d ' ')
	[ -n "$J1" ] && echo "status $J1 fields: $(fail2ban-client status "$J1" 2>&1 | sed -E 's/:.*$//; s/^[ |`-]+//' | tr '\n' ';')"
else echo "not installed"; fi

echo
echo "## pending updates as bare"
if command -v apt-get >/dev/null; then
	echo "apt-get -s upgrade: exit=$(as bare apt-get -s -o Debug::NoLocking=1 upgrade >/dev/null 2>&1; echo $?) inst_lines=$(as bare apt-get -s -o Debug::NoLocking=1 upgrade 2>/dev/null | grep -c '^Inst')"
	echo "security inst lines: $(as bare apt-get -s -o Debug::NoLocking=1 upgrade 2>/dev/null | grep '^Inst' | grep -c -i security)"
	[ -x /usr/lib/update-notifier/apt-check ] && echo "apt-check (updates;security): $(as bare /usr/lib/update-notifier/apt-check 2>&1 | tail -1)"
fi
if command -v dnf >/dev/null; then
	echo "dnf check-upgrade --security --cacheonly: exit=$(as bare dnf -q --cacheonly check-upgrade --security >/dev/null 2>&1; echo $?) err='$(as bare dnf -q --cacheonly check-upgrade --security 2>&1 >/dev/null | head -1 | cut -c1-100)'"
	echo "rpm -qa as bare: $(as bare rpm -qa 2>/dev/null | wc -l) packages"
fi

echo
echo "## certificates"
for d in /etc/letsencrypt/live /etc/letsencrypt/archive /var/lib/caddy/.local/share/caddy/certificates; do
	[ -e "$d" ] && echo "$d: $(meta "$d") bare=$(readable bare "$d")" || echo "$d: absent"
done
