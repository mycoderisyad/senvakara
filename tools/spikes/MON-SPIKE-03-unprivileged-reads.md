# MON-SPIKE-03 — What an unprivileged user can read

> The throw-away code of this spike (`tools/spikes/mon-NN-*`) was removed from the tree on 2026-12-11 to keep the repository clean. Paths below that point into it are in git history at commit `5bbeb79`. The Sentry envelope fixtures moved to `tools/test-fixtures/sentry-envelopes/`.

Date: 2026-12-11. Question: what can the agent read as a dedicated system user with no shell, which group or capability does each source need, and how does it read Docker without membership of the `docker` group (which Docker's documentation says "grants root-level privileges to the user")?

**Result: go, with one small privileged piece.** The agent runs as its own system user in `systemd-journal` (plus `adm` on Debian and Ubuntu). It reads host metrics, cgroups, the journal and the Debian-family log files with that alone. Container names, state, logs, stats and events come through a **read-only Docker gate**: a socket unit of ours with a fixed allow-list of `GET` paths, served by a tiny separate helper that alone holds the `docker` group. Membership of `docker` for the agent itself is an explicit opt-in with a warning. The decision is in "Decision" below.

Every row is marked **observed** (seen on a host in this run) or **documented** (read in the cited documentation, not seen here).

## Hosts

| Name | OS | Kernel | systemd | Docker | Role in this spike |
|---|---|---|---|---|---|
| `ubuntu-empty` | Ubuntu 24.04.5 LTS, 1 vCPU / 1 GB | 6.8.0-149-generic | 255.4-1ubuntu8.18 | Docker CE 29.10.2 (API 1.57), Compose v5.8.1, installed here | Throw-away: installs, a system user, transient and socket units |
| `ubuntu-app` | Ubuntu 24.04.5 LTS | 6.8.0-149-generic | 255.4-1ubuntu8.19 | Docker CE 29.10.1, Compose project of six containers | Production: read-only |
| `fedora` | Fedora Linux 45 (Xfce), SELinux enforcing | 7.3.4-300.fc45 | 262.1-1.fc45 | `moby-engine` 29.9.3, one container | Owner's machine: read-only |

There is no Debian host; every Debian row is **not run**.

## What was run

Scripts in `tools/spikes/mon-03-unprivileged/`; none contains host data.

- `probe-readonly.sh` (all three hosts, as root): every check runs as uid/gid 65534 through `setpriv --reuid=65534 --regid=65534 --clear-groups` or `--groups <gid>` to simulate membership of `systemd-journal`, `adm`, `wheel` and, for the Docker socket only, `docker`. No account is created. It prints modes, owners, ACLs, counts and exit codes; log lines, environments and container names are never printed, container ids are replaced by `<id>`. `CapEff` of the probe was `0` on every host.
- `probe-selinux.sh` (`fedora`, as root): the same reads from transient units (`systemd-run --wait --pipe -p User=nobody`), `dnf` from a unit with a `StateDirectory`, one attempt to start a unit in a confined domain, the resulting denial.
- `setup-throwaway.sh` (`ubuntu-empty`): Docker Engine and Compose from Docker's apt repository, host nginx, fail2ban, a two-container Compose app (`nginx:alpine` with `json-file` logs and a fake environment variable, `redis:alpine` with the `journald` log driver), the system user `mon03agent` (`useradd --system --shell /usr/sbin/nologin`).
- Events made on `ubuntu-empty`: one failed key login from this PC (a fresh key not in `authorized_keys`), the accepted key logins of the run, a `sudo` use, a container restart, six requests to host nginx. Failed password and invalid-user entries came from Internet scanners already hitting the host. On `fedora` the only events used are this run's own password login and `sudo` calls.
- `collect-check.sh` and `unit-matrix.sh` (`ubuntu-empty`): every collector source tried once from inside transient units running as `mon03agent` with different directive sets, then `systemd-analyze security` of the proposed set.
- `docker-ro-helper.py`, `mon03-dockro.socket`, `mon03-dockro@.service` (`ubuntu-empty`): a prototype of the read-only Docker gate, exercised with allowed and forbidden requests.

## Per-host tables

"Bare" means uid 65534 with no supplementary group. "Grant" is the smallest grant that made the read work here.

### `ubuntu-empty` (Ubuntu 24.04, observed unless marked)

| Source | Path or command | As found | Bare | Smallest grant |
|---|---|---|---|---|
| journald, system and other users | `journalctl -o json`, `--show-cursor` / `--after-cursor` | `/var/log/journal` `root:systemd-journal 2755`, ACL `group:adm:r-x` (also default ACL); `system.journal` `640`, ACL `group:adm:r--` | no (0 entries and the hint "not seeing messages from other users and the system") | `systemd-journal` or `adm`: 500 of 500 entries, 5 distinct `_UID`s, root and system entries, resume after cursor exit 0 |
| SSH and sudo entries | journal; `/var/log/auth.log` | journal as above; `auth.log` `syslog:adm 640` | no | journal: `systemd-journal`; file: `adm` |
| `/var/log/syslog` | file | `syslog:adm 640` | no | `adm` |
| nginx logs | `/var/log/nginx/{access,error}.log` | dir `root:adm 755`, files `www-data:adm 640`; logrotate `create 0640 www-data adm` | no | `adm` |
| fail2ban client | `fail2ban-client status [jail]` | socket `/var/run/fail2ban/fail2ban.sock` `root:root 700` | no | root only |
| fail2ban log | `/var/log/fail2ban.log` | `root:adm 640`; logrotate `create 640 root adm` | no | `adm` |
| cgroup of a unit | `/sys/fs/cgroup/system.slice/ssh.service/{cpu.stat,memory.current,memory.stat,io.stat,pids.current,memory.events,cpu.pressure,memory.pressure,io.pressure}` | dir `755`, files `444` | yes, all nine | none |
| cgroup of a container | `/sys/fs/cgroup/system.slice/docker-<id>.scope/` (same files) | same | yes | none |
| Container names | see "Docker" | | no | gate (below), `docker`, or `journald` log driver + `systemd-journal` |
| Container logs, `json-file` | `/var/lib/docker/containers/<id>/<id>-json.log` | `root:root 640` in dirs `710` | no | gate, `docker`, or `CAP_DAC_READ_SEARCH` |
| Container logs, `journald` driver | journal, fields `CONTAINER_NAME`, `CONTAINER_ID`, `IMAGE_NAME`… | journal | no | `systemd-journal` |
| Host metrics | `/proc/{stat,meminfo,loadavg,diskstats,net/dev}`, `/proc/pressure/{cpu,memory,io}`, `statvfs` | world-readable | yes | none |
| Listening sockets | `ss -ltn`, `/proc/net/tcp` | | yes (7 of 7 listeners, with owner uid and inode) | none |
| …with owning process | `ss -ltnp` | | no (0 of 7) | `CAP_DAC_READ_SEARCH` **and** `CAP_SYS_PTRACE` together (7 of 7); either alone gave 0 |
| Other users' processes | `/proc/<pid>/{stat,status,cmdline}` | `/proc` mounted `rw,nosuid,nodev,noexec,relatime` (no `hidepid`) | yes | none |
| …`io`, `environ`, `exe`, `fd` | | | no | root (fd listing with `CAP_DAC_READ_SEARCH`) |
| Accounts | `/etc/passwd`, `/etc/group` | `644` | yes | none |
| Authorized keys | `/root/.ssh/authorized_keys` | `600` | no | root only |
| Pending updates | `apt-get -s upgrade`; `/usr/lib/update-notifier/apt-check` | | yes (both) | none |
| Certificates | `/etc/letsencrypt` | absent | — | documented: `0700` dirs, "accessible only to servers that run as the root user" (Certbot) |

### `ubuntu-app` (Ubuntu 24.04, production, observed, read-only)

Same results as `ubuntu-empty` for every source present, with these differences:

| Source | As found | Bare | Grant |
|---|---|---|---|
| journald | as on `ubuntu-empty`; a `user-<uid>.journal` carries ACL `user:<user>:r--,group:adm:r-x` | no | `systemd-journal` or `adm` (500 of 500, root entries, cursor resume works) |
| `auth.log`, `syslog` | `syslog:adm 640`; rsyslog `$FileOwner syslog`, `$FileGroup adm`, `$FileCreateMode 0640`; no rotated copies yet | no | `adm` |
| nginx, Caddy, fail2ban on the host | absent (the web server runs in a container) | — | — |
| Docker | `systemd` cgroup driver, cgroup v2, `json-file` logs, 6 running; `config.v2.json` and `hostconfig.json` `root:root 600`, `-json.log` `640` in `710` dirs | no | gate or `docker` |
| cgroups of `ssh.service` and of a container | all nine files present | yes | none |
| `/home/<user>/.ssh/authorized_keys` | `600` | no | root only |
| `apt-check` | printed `updates;security` counts | yes | none |

### `fedora` (Fedora 45, SELinux enforcing, owner's machine, observed, read-only)

| Source | Path or command | As found | Bare | Smallest grant |
|---|---|---|---|---|
| journald | as on Ubuntu | `/var/log/journal` `root:systemd-journal 2755`, ACL `group:adm:r-x,group:wheel:r-x` (and default ACL) | no | `systemd-journal`, `adm` or `wheel`: 500 of 500, 3 distinct `_UID`s. `wheel` is the administrators' group: not for the agent |
| SSH and sudo entries | journal; `/var/log/secure` | `secure` and its rotations `root:root 600`, `var_log_t`; rsyslog has no `FileGroup` | no | journal: `systemd-journal`; `secure`: root only |
| `/var/log/messages` | file | `root:root 600` | no | root only (use the journal) |
| `/var/log/audit/audit.log` | file | `root:root 600`, `auditd_log_t` | no | root only |
| nginx / httpd log dirs | `/var/log/nginx`, `/var/log/httpd` | `root:root 711` / `700`, `httpd_log_t` (the nginx package is not installed; the directory exists) | no | root only as found |
| fail2ban | not installed | — | — | not run |
| cgroup of a unit | `/sys/fs/cgroup/system.slice/sshd.service/` | `755` / `444`, `cgroup_t` | yes, all nine | none |
| cgroup of a container | `/sys/fs/cgroup/system.slice/docker-<id>.scope/` | same | yes | none |
| Docker | socket `root:docker 660` `container_var_run_t`; `/var/lib/docker` `710`; config `600`; `-json.log` `640` `container_log_t`; `systemd` driver, `json-file` | no | gate (not run here) or `docker` |
| Host metrics, `/proc/pressure/*` | | | yes | none |
| `ss -ltnp` owner process | | | 0 of 20 | root |
| `/proc/<pid>/` of others | no `hidepid` | | `stat`, `status`, `cmdline` yes; `io`, `environ`, `exe`, `fd` no | — |
| `/etc/ssh/sshd_config` | `root:root 600` | | no | root only (on Ubuntu it is `644`) |
| Authorized keys | `/home/<user>/.ssh/authorized_keys` `600`, `ssh_home_t` | | no | root only |
| Pending updates | `dnf -q --cacheonly check-upgrade --security` | | fails as nobody with no writable home (`cannot create directories … /.local/state`) | none, given a writable home: from a unit with `StateDirectory=` and `HOME` set to it, exit 100 (updates pending) and `updateinfo list --security` listed entries |
| Certificates | `/etc/letsencrypt/{live,archive}` | `root:root 700`, `cert_t` | no | root only (confirmed) |

**SELinux** (observed): a unit we start from a file labelled `bin_t` runs as `system_u:system_r:unconfined_service_t:s0`, with or without `User=nobody`. From there the journal (with `systemd-journal`), cgroup files and `/proc/pressure` read normally, and no AVC denial was logged. So SELinux neither blocks nor confines our agent as shipped: confinement would need a policy module of our own. Starting a unit with `SELinuxContext=system_u:system_r:syslogd_t:s0` failed with `203/EXEC` and the denial `denied { entrypoint } comm="(id)" scontext=system_u:system_r:syslogd_t:s0 tcontext=system_u:object_r:bin_t:s0 tclass=file`: an existing confined domain cannot be borrowed. (`ausearch -m avc -ts recent` returned nothing; the record was found in the journal under `-t audit` and `setroubleshoot`.)

## Where SSH and sudo entries land

| Host | SSH | sudo | Files |
|---|---|---|---|
| Ubuntu 24.04 (observed both) | `SYSLOG_IDENTIFIER=sshd`; `_SYSTEMD_UNIT=ssh.service` for authentication, `session-N.scope` for session lines | `SYSLOG_IDENTIFIER=sudo`, `_TRANSPORT=syslog`, `SYSLOG_FACILITY=10`, unit `session-N.scope` | `/var/log/auth.log` `syslog:adm 640` |
| Fedora 45 (observed) | `SYSLOG_IDENTIFIER=sshd-session`; unit `sshd.service` or `session-N.scope` | as Ubuntu | `/var/log/secure` `root:root 600` |
| Debian 12 (not run) | documented: "From bookworm, `rsyslog` is no longer installed by default", so on fresh installs the journal is the only place | | `auth.log` absent unless rsyslog was kept |

The agent therefore filters the journal by `SYSLOG_IDENTIFIER` in `{sshd, sshd-session, sudo}`, not by unit name.

## Log line formats (placeholders replace users, addresses, ports, pids, fingerprints, commands)

Journal, `short-iso`, Ubuntu 24.04:

```
<time> <host> sshd[<pid>]: Accepted publickey for <user> from <addr> port <port> ssh2: ED25519 SHA256:<fp>
<time> <host> sshd[<pid>]: pam_unix(sshd:session): session opened for user <user>(uid=0) by <user>(uid=0)
<time> <host> sshd[<pid>]: Connection closed by authenticating user <user> <addr> port <port> [preauth]
<time> <host> sshd[<pid>]: Failed password for <user> from <addr> port <port> ssh2
<time> <host> sshd[<pid>]: Invalid user <user> from <addr> port <port>
<time> <host> sudo[<pid>]:     <user> : PWD=<dir> ; USER=<user> ; COMMAND=<cmd>
<time> <host> sudo[<pid>]: pam_unix(sudo:session): session opened for user <user>(uid=0) by <user>(uid=0)
```

A rejected key leaves only the `Connection closed by authenticating user … [preauth]` line (observed: the one failed key attempt of this run made no "Failed publickey" line). The same messages appear in `auth.log` with an RFC 3339 timestamp; the `sudo` line there has no `[pid]`.

Fedora 45:

```
<time> <host> sshd-session[<pid>]: Accepted password for <user> from <addr> port <port> ssh2
<time> <host> sshd-session[<pid>]: pam_unix(sshd:session): session opened for user <user>(uid=1000) by <user>(uid=0)
<time> <host> sudo[<pid>]:   <user> : PWD=<dir> ; USER=root ; COMMAND=<cmd>
<time> <host> sudo[<pid>]:   <user> : a password is required ; PWD=<dir> ; USER=root ; COMMAND=<cmd>
```

nginx (Ubuntu package, its default log format), `/var/log/nginx/access.log`:

```
<addr> - - [11/Dec/2026:08:43:46 +0000] "GET /nope HTTP/1.1" 404 162 "-" "curl/8.5.0"
```

fail2ban (Ubuntu), `/var/log/fail2ban.log`:

```
2026-12-11 08:41:53,302 fail2ban.filter         [<pid>]: INFO    [sshd] Found <addr> - 2026-12-11 08:41:53
2026-12-11 08:41:52,403 fail2ban.actions        [<pid>]: WARNING [sshd] <addr> already banned
```

`fail2ban-client status` fields (as root): `Status`, `Number of jail`, `Jail list`. `fail2ban-client status sshd`: `Status for the jail`, `Filter` (`Currently failed`, `Total failed`, `Journal matches`), `Actions` (`Currently banned`, `Total banned`, `Banned IP list`). The Ubuntu `sshd` jail reads the journal (`Journal matches: _SYSTEMD_UNIT=sshd.service + _COMM=sshd`). The client needs root (socket `0700`); the log file (`adm`) carries `Found`, `Ban`, `Unban` and is the agent's source.

Caddy (documented only, not installed anywhere): the `log` directive writes to `stderr` by default, in `json` when `stderr` is not a terminal; a file output uses mode `600` by default. Under a systemd unit, `stderr` goes to the journal, so Caddy access logs would be read through `systemd-journal`. No access log exists without the `log` directive.

## cgroups

| Host | cgroup | Docker driver | Unit path | Container path |
|---|---|---|---|---|
| all three (observed) | v2 (`cgroup2fs`) | `systemd` | `system.slice/<unit>.service` (`ssh.service`, `sshd.service`), equal to `systemctl show -p ControlGroup` | `system.slice/docker-<id>.scope`, from `/proc/<pid>/cgroup` = `0::/system.slice/docker-<id>.scope` |

The path the plan inferred for a plain unit is confirmed. Docker documents `/sys/fs/cgroup/docker/<longid>/` for the `cgroupfs` driver (not seen here). All nine files of §4.3 plus `memory.pressure` and `io.pressure` exist and are mode `444` in `755` directories: readable by anyone, inside every sandbox tried (`ProtectControlGroups=yes` only makes them read-only).

## Docker without the `docker` group

### What a non-root user sees (observed on all three hosts)

- **Ids and resource use, yes.** `system.slice/docker-<id>.scope` directories and their files are world-readable.
- **Names, no.** Tried: cgroup xattrs (`user.invocation_id`, `user.delegate`, `trusted.*`, and `security.selinux` on Fedora; no name); `systemctl show docker-<id>.scope` (`Description=libcontainer container <id>`); `/run/systemd/transient/docker-<id>.scope` (`644`, same description); `/run/docker` (`700`); `/var/lib/docker/containers` (`710`); the container's `hostname` file (`644` but behind `710`). `/proc/<container pid>/cmdline` and `comm` are readable but name the process, not the container.
- **Exception:** containers logging with the `journald` driver carry `CONTAINER_NAME`, `CONTAINER_ID_FULL` and `IMAGE_NAME` in the journal (observed for `redis:alpine` on `ubuntu-empty`, documented by Docker), readable with `systemd-journal`. Default is `json-file` on all three hosts, so this covers few containers. dockerd's own info lines once carried an endpoint name (`ep=<name>`) when a container joined a network: not documented, not to be relied on.

### Routes

| Route | What it gives | Cost and risk | Verdict |
|---|---|---|---|
| 1. cgroups only | per-container CPU, memory, I/O, pids, pressure, by id | nothing; no names, state, logs or events | always on; the fallback |
| 2a. Read `/var/lib/docker/containers/<id>/` via `CAP_DAC_READ_SEARCH` (ambient) | names, config, `json-file` logs | observed: the same unit also read `/etc/shadow` and `config.v2.json` (the container's environment). The capability bypasses read checks on every file; with `CAP_SYS_PTRACE` it is root for reading | rejected |
| 2b. `journald` log driver | names and logs through `systemd-journal` | the user changes daemon or Compose configuration and restarts containers; no state, health or stats | mention in the docs, not the default |
| 3a. `docker` group for the agent | the whole API | root-equivalent (Docker: "grants root-level privileges"); a compromised agent owns the host | opt-in only, with that warning |
| 3b. **Read-only gate of ours** | list (names, image, state, status, health, labels, ports), logs, stats, events | one socket unit and one small helper installed by the one-click setup (which already runs with sudo once); the helper holds the `docker` group, so its code must be small and reviewed | **default** |
| 3c. Docker authorization plugin | filtering inside dockerd | needs `--authorization-plugin` in the daemon's configuration and, by the docs, a daemon restart for a new plugin; it applies to every client, the user's own CLI included; the engine "fails closed", so a fault of ours blocks the user's Docker; the plugin sees the user only from a TLS certificate subject | rejected for one-click |
| 3d. Rootless Docker | a daemon the user owns | a different daemon; it does not make the system daemon's containers readable (inferred: separate socket and user; the docs say nothing on seeing the system daemon's containers) | not a monitoring route |
| 3e. `docker context` / TCP with TLS | the API over TCP with client certificates | still all-or-nothing, plus a TCP listener and certificate management | rejected |
| 4. Nothing without root | — | see "Not available without root" | — |

### The gate, as tried on `ubuntu-empty` (observed)

`mon03-dockro.socket` listens on `/run/mon03-dockro.sock` (`root:<agent group> 0660`, `Accept=yes`). Each connection starts `mon03-dockro@.service`: a `DynamicUser` whose only grant is `SupplementaryGroups=docker`, no capabilities, `PrivateNetwork=yes`, `ProtectProc=invisible`, `ProcSubset=pid`, `RestrictAddressFamilies=AF_UNIX`, `SystemCallFilter=@system-service` (offline `systemd-analyze security`: **0.6 SAFE**). It reads one request, accepts only `GET` with a path on the allow-list `/_ping`, `/version`, `/events`, `/containers/json`, `/containers/<hex id>/logs`, `/containers/<hex id>/stats` (optional `/v1.NN` prefix), drops the client's headers, sends a request of its own making to `/run/docker.sock` and relays the answer.

| Request as the agent's user | Result |
|---|---|
| `/containers/json`, also `/v1.47/containers/json?all=1` | 200; names, state, status, label keys; the container's environment variable is absent |
| `/containers/<id>/stats?stream=false`, `/containers/<id>/logs?stdout=1&stderr=1&tail=5` | 200 |
| `/events?since=…` (streamed for 2 s) | 200, 16 events including the restart |
| `/containers/<id>/json` (inspect: `Config.Env`), `/export`, `/archive?path=/etc`, `/info`, a path by name, `POST …/restart`, `/containers/json/../<id>/json` with `--path-as-is`, a request with `Upgrade:` | 403 |
| any request as `nobody` (not in the socket's group) | connection refused by permissions |

Why an allow-list and not "GET only": the Engine API v1.57 has 44 `GET` paths, among them `/containers/{id}/export` and `/archive` (file contents), `/containers/{id}/attach/ws` (a websocket attach), `/images/{name}/get`, `/swarm/unlockkey`, `/secrets` and `/configs`. `/containers/json` (`ContainerSummary`) has no `Config`, so no environment; inspect (`ContainerInspectResponse`) does. The restart count is only in inspect: the agent derives restarts from `/events` (`die`/`start`) and from the `Status` text instead.

The prototype is Python and an idea check. The shipped helper would be Rust, part of the agent's release, fuzzed on hostile requests, and reviewed on its own in phase 8.

## The unit

Transient units as `mon03agent` on `ubuntu-empty` (`collect-check.sh`, observed):

| Directive set | Breaks |
|---|---|
| user only | journal, `auth.log`, `syslog`, nginx, `fail2ban.log` (as expected) |
| + `SupplementaryGroups=systemd-journal adm` | nothing of the collector's |
| + the hardening list below | nothing; the state dir, SQLite, the agent's Unix socket in `RuntimeDirectory`, `/tmp` all work; writing `/etc` fails |
| + `ProtectProc=invisible` | other users' processes vanish (`/proc` shows 4 pids instead of 120): process discovery for bare processes |
| + `ProcSubset=pid` | `/proc/stat`, `meminfo`, `loadavg`, `diskstats`, `net/dev`, `pressure`, `/proc/net/tcp`: all host metrics |
| + `PrivateNetwork=yes` | `ss`, `/proc/net/tcp`, HTTP to `127.0.0.1` |
| + `PrivateUsers=yes` | nothing observed (journal, logs and gate still readable) |
| `RestrictAddressFamilies` without `AF_NETLINK` | nothing (`ss` still listed; the agent reads `/proc/net/tcp` itself) |
| + `IPAddressDeny=any`, `IPAddressAllow=localhost` | nothing (loopback HTTP works) |
| `ProtectHome=read-only` instead of `yes` | nothing gained: other users' keys stay unreadable |
| `CAP_DAC_READ_SEARCH` ambient, no groups | nothing breaks, and `/etc/shadow` and `config.v2.json` become readable |

Proposed directives (all passed with every collector source still readable):

```ini
User=senvakara-agent
Group=senvakara-agent
SupplementaryGroups=systemd-journal adm   ; adm only where it exists and owns log files
StateDirectory=senvakara-agent
RuntimeDirectory=senvakara-agent
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
DevicePolicy=closed
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
SystemCallArchitectures=native
SystemCallFilter=@system-service
SystemCallFilter=~@privileged @resources
SystemCallErrorNumber=EPERM
CapabilityBoundingSet=
AmbientCapabilities=
KeyringMode=private
RemoveIPC=yes
UMask=0077
IPAddressDeny=any          ; collector only; the hub role needs outbound checks
IPAddressAllow=localhost
```

`systemd-analyze security` of that set (with `AF_NETLINK` still allowed and without `PrivateUsers`), systemd 255: **1.3 OK**. The remaining points are `PrivateNetwork` (0.5), the address families (0.5), `ProtectProc`/`ProcSubset` (0.3), `PrivateUsers` (0.2), `SupplementaryGroups` (0.1) and `RootDirectory` (0.1); each but `PrivateUsers` is a source the agent needs. `PrivateUsers=yes` passed here and is a candidate once it has been run on Fedora and Debian.

## Decision

1. **Account:** a system user `senvakara-agent` (name to be fixed in phase 5) with no shell and no home, in `systemd-journal` on every distribution, plus `adm` where the group exists and owns the files to read (Debian and Ubuntu: `auth.log`, `syslog`, nginx, `fail2ban.log`). Never `wheel` (Fedora's journal ACL grants it, but it is the administrators' group) and never `docker` by default.
2. **Docker:** cgroups for resource use always (no grant); the read-only gate of ours for names, state, health, logs, stats and events, installed by the agent's install module as a socket unit with a separate helper that alone holds the `docker` group. The user is told: "Container names, status and logs are read through a small read-only gate that only allows listing, logs, stats and events; it cannot start, stop or inspect containers or read their settings." They can switch the gate off (containers then show as ids with resource use only) or, explicitly, add the agent to `docker` with the warning that this equals root. To record in an ADR (ADR-044 Open item).
3. **Unit:** the directive list above. Not `ProcSubset=pid`, `PrivateNetwork=yes` or `ProtectProc=invisible`: each removes a source.
4. **SELinux:** shipped as `unconfined_service_t` on Fedora (observed: no denial for any source). A policy module is a phase 8 question, not a phase 5 blocker.
5. **Reported as "not available without root"** (shown as such in the UI, never silently missing):
   - `fail2ban-client` (socket `0700` root): the log file is read instead where it is group `adm`; on hosts where it is not, fail2ban shows "needs root".
   - The process that owns a listening port when it belongs to another user: `ss -ltnp` needed both `CAP_DAC_READ_SEARCH` and `CAP_SYS_PTRACE`. The agent reports port and owning uid from `/proc/net/tcp`, maps container ports through the gate, and leaves the rest unattributed.
   - `/proc/<pid>/io`, `environ`, `exe`, `fd` of other users.
   - Authorised keys of root and other users (`600` in `700`/`750` homes): no hash comparison without root. What is available: `/etc/passwd` and `/etc/group` changes, and key **use** from the journal (`Accepted publickey … SHA256:<fp>`).
   - Certificate files under `/etc/letsencrypt` (`0700`, confirmed on `fedora`): certificate expiry is read from the TLS handshake with the local listener instead (not tested here: no TLS listener on the test hosts).
   - On Fedora: `/var/log/secure`, `/var/log/messages`, `audit.log` (`root 600`) and the nginx/httpd log directories (`711`/`700` as found): the journal covers SSH and sudo; web server files there need root or an ACL the user agrees to at install (not tested).
   - `/etc/shadow`, `/etc/ssh/sshd_config` on Fedora (`600`).
6. **Pending updates:** `apt-get -s upgrade` or `apt-check` as the agent (Ubuntu, observed); `dnf --cacheonly check-upgrade --security` with `HOME` set to the agent's state directory (Fedora, observed: exit 100 means updates pending).

## Left on `ubuntu-empty`

Installed and running: Docker CE 29.10.2 with the Compose plugin (Docker's apt repository, `/etc/apt/sources.list.d/docker.sources`), the Compose app `mon03app` from `/opt/mon03app/compose.yaml` (`mon03app-web-1` on `127.0.0.1:8081`, `mon03app-cache-1` with `journald` logs, 64 MB limit each, `restart: unless-stopped`), host nginx on port 80 with its default site, fail2ban with the Ubuntu `sshd` jail, the `acl` package. Removed: the user and group `mon03agent`, the gate's socket and service units and socket file, `/usr/local/lib/mon03`, all transient units. No SSH key was added. `ubuntu-app` and `fedora` were only read; on `fedora` the transient units ended with their runs, the probe's state directory was deleted, and the one AVC record from the confined-domain attempt stays in the audit log.

## Not checked here

- Debian (no host): `auth.log` absence on Debian 12 is documented only; group `adm` ownership of nginx logs on Debian is expected from the shared packaging but not seen.
- cgroup v1 and the `cgroupfs` Docker driver (no host uses them).
- Podman, rootless Docker, Docker Desktop, containerd without Docker.
- Caddy on any host (documented only) and nginx as packaged by Fedora (not installed there).
- Log rotation observed in practice: the `create` lines and rsyslog's file mode are read from configuration; no rotation happened during the run.
- Whether a default ACL on a Fedora log directory survives logrotate's `create` (the possible opt-in for Fedora web server logs).
- The gate on Fedora under SELinux, and the gate in Rust.
- `PrivateUsers=yes` on Fedora and Debian; `systemd-analyze security` on systemd 262.
- TLS handshake certificate reading; `hidepid` hosts (none of the three uses it).
- fail2ban on Fedora (logs to the journal or a file is not known here).

## Sources

Read on 2026-12-11.

- `journalctl(1)`: <https://man7.org/linux/man-pages/man1/journalctl.1.html> ("Members of the groups "systemd-journal", "adm", and "wheel" can read all journal files"; cursor options)
- `systemd.exec(5)`: <https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html> (`ProtectProc=`, `ProcSubset=`, `ProtectHome=`, `ProtectSystem=strict`, `PrivateUsers=`, `SupplementaryGroups=`, `AmbientCapabilities=`, `SystemCallFilter=@system-service`)
- `capabilities(7)`: <https://man7.org/linux/man-pages/man7/capabilities.7.html>
- Docker group warning: <https://docs.docker.com/engine/install/linux-postinstall/>; install on Ubuntu: <https://docs.docker.com/engine/install/ubuntu/>; runtime metrics and cgroup paths: <https://docs.docker.com/engine/containers/runmetrics/>; journald log driver: <https://docs.docker.com/engine/logging/drivers/journald/>; authorization plugins: <https://docs.docker.com/engine/extend/plugins_authorization/>; rootless mode: <https://docs.docker.com/engine/security/rootless/>; Engine API v1.57: <https://docs.docker.com/reference/api/engine/version/v1.57.yaml>
- Caddy `log` directive: <https://caddyserver.com/docs/caddyfile/directives/log>
- Certbot, "Where are my certificates?": <https://eff-certbot.readthedocs.io/en/stable/using.html>
- Debian 12 release notes, changes to system logging: <https://www.debian.org/releases/bookworm/amd64/release-notes/ch-information.en.html>
- `/proc` and `hidepid`: <https://docs.kernel.org/filesystems/proc.html>
