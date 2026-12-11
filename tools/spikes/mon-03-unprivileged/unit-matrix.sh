#!/bin/bash
# MON-SPIKE-03: run collect-check.sh as the spike's system user inside
# transient units with different sandbox directives, then score the proposed
# unit with systemd-analyze security. Run as root on the throw-away host after
# setup-throwaway.sh; expects /usr/local/lib/mon03/collect-check.sh.
set -u
CHECK=/usr/local/lib/mon03/collect-check.sh
BASE=(-p User=mon03agent -p Group=mon03agent -p StateDirectory=mon03agent -p RuntimeDirectory=mon03agent)
SUPP=(-p "SupplementaryGroups=systemd-journal adm")
HARD=(
	-p NoNewPrivileges=yes
	-p ProtectSystem=strict
	-p ProtectHome=yes
	-p PrivateTmp=yes
	-p PrivateDevices=yes
	-p DevicePolicy=closed
	-p ProtectKernelTunables=yes
	-p ProtectKernelModules=yes
	-p ProtectKernelLogs=yes
	-p ProtectControlGroups=yes
	-p ProtectClock=yes
	-p ProtectHostname=yes
	-p "RestrictAddressFamilies=AF_UNIX AF_NETLINK AF_INET AF_INET6"
	-p RestrictNamespaces=yes
	-p RestrictRealtime=yes
	-p RestrictSUIDSGID=yes
	-p LockPersonality=yes
	-p MemoryDenyWriteExecute=yes
	-p SystemCallArchitectures=native
	-p SystemCallFilter=@system-service
	-p "SystemCallFilter=~@privileged @resources"
	-p SystemCallErrorNumber=EPERM
	-p CapabilityBoundingSet=
	-p KeyringMode=private
	-p RemoveIPC=yes
	-p UMask=0077
)
run() { # run <label> <extra -p args...>
	printf '%-26s ' "$1"
	systemd-run --quiet --wait --pipe --collect "${@:2}" "$CHECK" </dev/null 2>&1 | tail -1
}

run "bare user" "${BASE[@]}"
run "+journal,adm groups" "${BASE[@]}" "${SUPP[@]}"
run "+hardening" "${BASE[@]}" "${SUPP[@]}" "${HARD[@]}"
run "+ProtectProc=invisible" "${BASE[@]}" "${SUPP[@]}" "${HARD[@]}" -p ProtectProc=invisible
run "+ProcSubset=pid" "${BASE[@]}" "${SUPP[@]}" "${HARD[@]}" -p ProcSubset=pid
run "+PrivateNetwork=yes" "${BASE[@]}" "${SUPP[@]}" "${HARD[@]}" -p PrivateNetwork=yes
run "+PrivateUsers=yes" "${BASE[@]}" "${SUPP[@]}" "${HARD[@]}" -p PrivateUsers=yes
run "-AF_NETLINK" "${BASE[@]}" "${SUPP[@]}" "${HARD[@]}" -p "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6"
run "+IPAddressDeny/localhost" "${BASE[@]}" "${SUPP[@]}" "${HARD[@]}" -p IPAddressDeny=any -p IPAddressAllow=localhost
run "ProtectHome=read-only" "${BASE[@]}" "${SUPP[@]}" "${HARD[@]}" -p ProtectHome=read-only
run "CAP_DAC_READ_SEARCH,no grp" "${BASE[@]}" "${HARD[@]}" -p CapabilityBoundingSet=CAP_DAC_READ_SEARCH -p AmbientCapabilities=CAP_DAC_READ_SEARCH

# Exposure score of the proposed unit: start it with a sleep, score, stop.
systemd-run --quiet --unit=mon03-score --collect "${BASE[@]}" "${SUPP[@]}" "${HARD[@]}" \
	-p IPAddressDeny=any -p IPAddressAllow=localhost /bin/sleep 120
sleep 1
systemd-analyze security --no-pager mon03-score.service
systemctl stop mon03-score.service
