#!/bin/bash
# MON-SPIKE-03: run INSIDE a candidate agent unit (see unit-matrix.sh). Tries
# every collector source once and prints name=ok or name=FAIL. Prints no log
# content, only whether the read worked (and counts).
export LC_ALL=C
r() { # r <name> <cmd...>
	if "${@:2}" >/dev/null 2>&1; then printf '%s=ok ' "$1"; else printf '%s=FAIL ' "$1"; fi
}
n() { # n <name> <cmd...>: ok when the command prints at least one line
	local c; c=$("${@:2}" 2>/dev/null | wc -l)
	if [ "$c" -gt 0 ]; then printf '%s=ok ' "$1"; else printf '%s=FAIL ' "$1"; fi
}
SCOPE=$(ls -d /sys/fs/cgroup/system.slice/docker-*.scope 2>/dev/null | head -1)
U=/sys/fs/cgroup/system.slice/ssh.service
[ -d $U ] || U=/sys/fs/cgroup/system.slice/sshd.service
CID=$(basename "$SCOPE" .scope); CID=${CID#docker-}

r proc_stat head -c1 /proc/stat
r meminfo head -c1 /proc/meminfo
r loadavg head -c1 /proc/loadavg
r diskstats head -c1 /proc/diskstats
r net_dev head -c1 /proc/net/dev
r psi head -c1 /proc/pressure/cpu
r statvfs df -P /
r cg_unit head -c1 $U/cpu.stat
r cg_unit_mem head -c1 $U/memory.stat
r cg_unit_io head -c1 $U/io.stat
r cg_unit_psi head -c1 $U/cpu.pressure
r cg_ctr head -c1 "$SCOPE/cpu.stat"
r cg_ctr_mem head -c1 "$SCOPE/memory.current"
n journal_sys journalctl -q -o json -n 5 _UID=0 --no-pager
n journal_ssh journalctl -q -o json -n 1 SYSLOG_IDENTIFIER=sshd --no-pager
n journal_sudo journalctl -q -o json -n 1 SYSLOG_IDENTIFIER=sudo --no-pager
n journal_ctr_name journalctl -q -o json -n 1 CONTAINER_NAME=mon03app-cache-1 --no-pager
r nginx_log head -c0 /var/log/nginx/access.log
r auth_log head -c0 /var/log/auth.log
r f2b_log head -c0 /var/log/fail2ban.log
r f2b_client fail2ban-client status
n ss_listen ss -ltnH
n proc_net_tcp tail -n +2 /proc/net/tcp
c=$(ls -d /proc/[0-9]* 2>/dev/null | wc -l); printf 'pids_visible=%s ' "$c"
sp=$(systemctl show -p MainPID --value ssh.service 2>/dev/null)
r other_pid_cmdline head -c1 /proc/$sp/cmdline
n unit_state systemctl show -p ActiveState -p NRestarts ssh.service
r passwd head -c1 /etc/passwd
r authkeys_root head -c0 /root/.ssh/authorized_keys
r apt_sim apt-get -s -o Debug::NoLocking=1 upgrade
r http_local curl -s -o /dev/null http://127.0.0.1/
n dockro curl -s --unix-socket /run/mon03-dockro.sock http://d/containers/json
r docker_sock curl -s -f --unix-socket /run/docker.sock http://d/_ping
r ctr_config head -c0 /var/lib/docker/containers/$CID/config.v2.json
r shadow head -c0 /etc/shadow
r state_write sh -c 'echo x > "$STATE_DIRECTORY/probe" && rm "$STATE_DIRECTORY/probe"'
r sqlite python3 -c 'import os,sqlite3; p=os.environ["STATE_DIRECTORY"]+"/t.db"; c=sqlite3.connect(p); c.execute("create table if not exists t(x)"); c.commit(); c.close(); os.remove(p)'
r unix_listen python3 -c 'import os,socket; p=os.environ["RUNTIME_DIRECTORY"]+"/agent.sock"; s=socket.socket(socket.AF_UNIX); s.bind(p); s.listen(1); s.close(); os.remove(p)'
r tmp_write sh -c 'echo x > /tmp/mon03 && rm /tmp/mon03'
r etc_write sh -c 'echo x > /etc/mon03probe'
echo
