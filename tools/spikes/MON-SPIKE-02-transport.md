# MON-SPIKE-02 — Desktop to agent transport

> The throw-away code of this spike (`tools/spikes/mon-NN-*`) was removed from the tree on 2026-12-11 to keep the repository clean. Paths below that point into it are in git history at commit `5bbeb79`. The Sentry envelope fixtures moved to `tools/test-fixtures/sentry-envelopes/`.

Date: 2026-12-11. Branch `feat/monitoring-0`. Spike crates: `tools/spikes/mon-02-transport/` (`agent/` host side, `client/` desktop side, each with its own empty `[workspace]`; commands in its `README.md`). Run logs stayed local in `tools/spikes/mon-02-transport/runs/` (ignored).

Question (`docs/MONITORING.md` §5.1 and §12, pass line in `docs/TASKS.md`): does a Unix socket on a monitored host answer through `direct-streamlocal@openssh.com` on stock sshd of Debian, Ubuntu and Fedora and after `security.ssh_hardening` ran; does the exec fallback (`senvakara-agent query` over SSH exec) work; what framing and version handshake does the agent speak?

**Result: go, with one correction to the plan.** `direct-streamlocal` worked on stock sshd of Ubuntu 24.04 (OpenSSH 9.6p1) and Fedora 45 (OpenSSH 10.5p1), as root and as non-root, and again on Ubuntu after the hardening module ran with default settings. The exec fallback worked everywhere streamlocal did, and in every case where sshd refused streamlocal, except a forced command. Correction: on OpenSSH 9.6p1, `AllowTcpForwarding no` and any `PermitOpen` other than `any` also block stream-local channels, so "a host that forbids stream-local forwarding" covers more configurations than `AllowStreamLocalForwarding` alone. Debian was not run (no Debian host).

## Versions

| Item | Version | Source |
|---|---|---|
| russh (client) | `=0.65.2`, `default-features = false`, `ring`, `flate2`, `rsa` | `apps/senvakara/Cargo.toml:37`, same line in `client/Cargo.toml`; resolved in `client/Cargo.lock` |
| tokio, anyhow (client) | 1.x, 1.x | `client/Cargo.lock` |
| libc (agent) | 0.2.191 | `agent/Cargo.lock` |
| rustc | 1.100.0 | MON-SPIKE-01 toolchain, unchanged |
| Host build | cargo-zigbuild 0.24.1 + Zig 0.17.1 from `tools/spikes/mon-01-static/.tools/` (not downloaded again), target `x86_64-unknown-linux-musl` | MON-SPIKE-01 |
| `mon02-agent` binary | 494,336 bytes, SHA-256 `c9c11483183c590b2aa13ed0861f43b087b5866c28c095d717ef0b624738a50d`; static (`check_static.py`: `type=EXEC PT_INTERP=None PT_DYNAMIC=no DT_NEEDED=0`); the same hash was printed by `sha256sum` on all three hosts after the copy | observed |
| OpenSSH client used for setup | OpenSSH_10.5p1 (Git for Windows) | `ssh -V` |

## What was run

1. Host side, `mon02-agent serve <socket>`: binds the socket, `chmod 0660`, one thread per connection and per request, logs each connection's `SO_PEERCRED` (pid, process name, uid, gid), closes a connection after `--idle` seconds without a frame (20 s in all runs), removes the socket and exits after `--lifetime`. `mon02-agent query <socket>` connects and copies stdin to the socket and the socket to stdout without buffering; it does not parse frames. Spike methods: `ECHO`, `BLOB(total, chunk)` (streamed answer), `TAIL(interval)` (endless stream until cancelled), `SLEEP(ms)`.
2. Desktop side, `mon02-client`: connects with a known_hosts check (`russh::keys::check_known_hosts_path` against `target/mon-hosts/known_hosts`; unknown or changed key is refused, certificates are refused), signs in with the key or password from `hosts.local`, and for each transport runs: HELLO, PING, 5 warm-up + N sequential 64-byte echoes (latency), three 1 MiB `BLOB` answers in 64 KiB chunks (throughput), a slow and a fast request on one channel (multiplexing), a 50 ms `TAIL` with 10 echoes in between then `CANCEL`, an echo after the cancel, ten "fresh channel + HELLO + one request" (cost of not keeping a channel), and a HELLO with an incompatible range (mismatch). Also `raw` (russh exec of `head -c`, no spike protocol), `idle`, `drop` (exit mid-tail without closing anything) and `quick` (open + HELLO + one echo, both transports).
3. Russh `Config` as in `crates/adapters-ssh` (`inactivity_timeout` 300 s, `keepalive_interval` 15 s, `nodelay` false), and once more with `nodelay = true`.
4. Hosts: `ubuntu-empty` (everything, including the refusal matrix and the hardening module), `ubuntu-app` (root only; listener run as `nobody` from a fresh `/tmp` directory; no configuration touched), `fedora` (the login user, no sudo except a read-only `sudo -S sshd -T` and `sudo -S ausearch`). The client ran on the Windows PC over the Internet to the two VPSes and over the LAN to `fedora`.

## Per host

Effective settings are from `sshd -T` (`fedora`: `sudo -S sshd -T`). Latency is the 64-byte echo round trip, client `nodelay` off, 200 samples; RTT is Windows `ping` (10 packets).

| | `ubuntu-empty` | `ubuntu-app` | `fedora` | Debian |
|---|---|---|---|---|
| OS, kernel | Ubuntu 24.04.5 LTS, 6.8.0-149-generic, 1 vCPU / 961 MB | Ubuntu 24.04.5 LTS, 6.8.0-149-generic, 2 vCPU | Fedora Linux 45 (Xfce), 7.3.4-300.fc45, SELinux Enforcing | not run |
| sshd | OpenSSH_9.6p1 Ubuntu-3ubuntu13.20 | OpenSSH_9.6p1 Ubuntu-3ubuntu13.20 | OpenSSH_10.5p1 | Debian 12 ships `1:9.2p1-2+deb12u10`, Debian 13 `1:10.0p1-7+deb13u4` (packages.debian.org, read 2026-12-11); not tested |
| `sshd_config.d/` before the spike | empty | empty | not readable without root; not listed | |
| AllowStreamLocalForwarding | yes | yes | yes | |
| AllowTcpForwarding | yes | yes | yes | |
| DisableForwarding | no | no | no | |
| PermitOpen | any | any | any | |
| StreamLocalBindUnlink | no | no | no | |
| PermitRootLogin (before) | yes | yes | prohibit-password | |
| streamlocal as root | OK | OK (listener uid `nobody`) | not run (no root login for this spike) | |
| streamlocal as non-root | OK for a user in the socket's group; refused for a user outside it (kernel, below) | not run (no other login on a production host) | OK (login user owns the socket) | |
| exec fallback | OK (root, in-group user); refused for out-of-group user (`query` exit 3, EACCES) | OK (root) | OK (login user) | |
| Peer seen by the agent (`SO_PEERCRED`) | streamlocal: process `sshd`, uid of the signed-in user; exec: `mon02-agent` (`query`), same uid | `sshd` / `mon02-agent`, uid 0 | `sshd-session` / `mon02-agent`, uid 1000 | |
| RTT (ping) | avg 23 ms (min 20, max 37) | avg 49 ms (min 33, max 94) | LAN; not pinged, echo min 2.3 ms | |
| Latency streamlocal, median / p95 | 29.30 / 51.24 ms | 37.01 / 46.54 ms | 4.08 / 12.40 ms | |
| Latency exec, median / p95 | 29.30 / 115.62 ms | 37.97 / 78.16 ms | 3.73 / 10.04 ms | |
| 1 MiB answer, median of 3 (streamlocal / exec) | 2.11 / 1.19 MB/s | 0.58 / 0.20 MB/s | 1.76 / 1.67 MB/s | |
| SELinux denials | n/a (AppArmor host) | n/a | `ausearch -m avc,user_avc -ts recent`: `<no matches>` after all runs | |

Both transports ran the full suite on every host with no failure: handshake, multiplexing (a fast echo sent after an 800 ms request always came back first), live tail with interleaved echoes, `CANCEL` answered by `END` status 1 within the 5 s limit, echo after cancel, mismatch.

### Latency and throughput, read honestly

- **Latency is the network round trip** for both transports: the median echo is within a few milliseconds of the ping RTT on every host (`ubuntu-empty` 29.3 ms against ping avg 23 ms, `ubuntu-app` 37.0 ms against ping min 33 ms); the agent and sshd add almost nothing. Neither transport is faster per request.
- **Throughput is bounded by the PC's link, not by the framing or the transport.** The russh `raw` baseline (exec of `head -c 1048576 /dev/zero`, no spike protocol) gave 0.45 to 1.40 MB/s on the VPSes and 1.33 to 1.85 MB/s to `fedora`, the same range as the framed answers; with 4 MiB the raw baseline rose to 2.7 to 5.2 MB/s on the VPSes (TCP ramp-up dominates 1 MiB). The OpenSSH client on the same paths: 4 MiB in about 1.0 to 1.5 s after sign-in to the VPSes; 16 MiB to `fedora` in 10.15 s (about 1.7 MB/s, the LAN path to that machine). Runs vary by a factor of 2 to 3 between minutes (`ubuntu-empty` after hardening: 3.11 MB/s streamlocal, 4.35 MB/s exec). Exec was slower than streamlocal in four pairs and faster in the two after hardening; no consistent difference is claimed.
- **Cost of a fresh channel** (open + HELLO + one request, median of 10, `nodelay` off / on): streamlocal `ubuntu-empty` 167.75 / 92.92 ms, `ubuntu-app` 175.06 / 191.94 ms, `fedora` 58.14 / 12.20 ms; one exec per request `ubuntu-empty` 181.30 / 114.43 ms, `ubuntu-app` 249.31 / 161.86 ms, `fedora` 115.97 / 71.51 ms. A long-lived channel per host is several RTTs cheaper per request than a channel or an exec per request.
- **`nodelay` matters for this protocol.** With the adapter's default (`nodelay = false`, Nagle on the PC's SSH socket), a small request sent right behind another waited for the first one's ACK: the fast echo of the multiplex test came back after 144.0 / 117.8 / 46.5 ms (`ubuntu-empty` / `ubuntu-app` / `fedora`); with `nodelay = true` after 28.2 / 36.6 / 3.4 ms. The sequential latency medians barely changed (29.30 to 27.89 ms on `ubuntu-empty`).
- **Not explained:** while a 50 ms tail streamed, echoes over streamlocal had a median of 90 to 134 ms on the VPSes (also with `nodelay`), over exec 21 to 66 ms; on the LAN both about 4.5 ms. The pattern suggests coalescing on the server side of the TCP connection, but the cause was not established.

### Dead peer

- Agent idle limit: a connection that sent HELLO and then nothing was closed by the agent after **20.0 s** (`idle` mode; agent log `no frame for 20s: peer presumed dead, closing`); the client saw end of stream.
- Desktop vanishes (`drop`, process exits mid-tail without closing): on `ubuntu-empty` and `fedora`, both transports, the agent logged `peer closed (EOF)` 0.4 to 0.5 s after the last line and then `write failed: Broken pipe (os error 32) (peer gone)` for the tail; no `query` process was left (`pgrep`). That is the case where the PC's TCP stack still sends a FIN. A silent loss (laptop sleeps, network drops) was not simulated; stock sshd has `ClientAliveInterval 0` on all three hosts, so it would not notice on its own; the agent's idle limit plus desktop pings (below) cover that.
- Mismatch: after MISMATCH the agent closed the connection and the client saw end of stream, on every host and transport.

## Refusal cases and the exact errors

All on `ubuntu-empty` (OpenSSH 9.6p1), drop-in `/etc/ssh/sshd_config.d/01-senvakara-spike02.conf`, `sshd -t` before every `systemctl reload ssh`, effective values checked with `sshd -T -C user=<u>,host=localhost,addr=127.0.0.1`; drop-in removed afterwards. `Match` cases were scoped to the throw-away user `svspike`; root was checked unaffected in the first one. `authorized_keys` cases edited only that user's file and restored it.

**What the client sees is the same in every refusal**, including a socket the user may not open and a socket path that does not exist:

```
russh::Error::ChannelOpenFailure(ConnectFailed)  -> Display "Failed to open channel (ConnectFailed)"
SSH_MSG_CHANNEL_OPEN_FAILURE reason 2 (ConnectFailed), server description "open failed"
```

(The description reaches the client only through `client::Handler::channel_open_failure`; `channel_open_direct_streamlocal` returns just the reason code, `russh-0.65.2/src/client/encrypted.rs:558-588`.) The desktop therefore cannot tell "forbidden by sshd" from "permission denied" from "socket missing" by the channel error. Only sshd's log tells them apart:

| Configuration | streamlocal | exec fallback | sshd log line |
|---|---|---|---|
| `AllowStreamLocalForwarding no` (global) | refused, root and non-root | works | `refused streamlocal port forward: originator  port 0, target <path>` |
| `AllowStreamLocalForwarding remote` (global) | refused | works | same |
| `AllowStreamLocalForwarding local` (global) | works | works | |
| `AllowTcpForwarding no` (global) | **refused**, root and non-root (run twice) | works | `Received request to connect to path <path>, but the request was denied.` |
| `Match User`: `AllowStreamLocalForwarding no` | refused for that user; root still OK | works | `refused streamlocal port forward ...` |
| `Match User`: `DisableForwarding yes` | refused | works | `refused streamlocal port forward ...` |
| `Match User`: `PermitOpen none` | **refused** | works | `... but the request was denied.` |
| `Match User`: `PermitOpen localhost:9` | **refused** | works | `... but the request was denied.` |
| `Match User`: `ForceCommand /bin/echo forced-command` | works | **broken**: the forced command runs instead of `query`; the client read `forc` as a frame length (`frame length 1668444006 outside 5..=1048576`); a diagnostic exec showed exit 0, stdout `forced-command` | |
| `authorized_keys`: `restrict` | refused | works | `refused streamlocal port forward ...` |
| `authorized_keys`: `no-port-forwarding` | refused | works | `refused streamlocal port forward ...` |
| `authorized_keys`: `restrict,port-forwarding` | works | works | |
| `authorized_keys`: `permitopen="localhost:9"` | refused | works | `... but the request was denied.` |
| `authorized_keys`: `command="/bin/echo forced-by-key"` | works | broken, as `ForceCommand` | |
| Socket `0660 svagent:svagent` in a `0750` directory, user not in the group | refused (by the kernel, not sshd) | refused: `query` exit 3, stderr `query: cannot connect to <path>: Permission denied (os error 13)` | `error: connect to <path> port -2 failed: Permission denied` |
| Socket path that does not exist (first run, Git Bash had rewritten the path) | refused, same client error | `bash: ...: No such file or directory`, exit 127 (the binary path was rewritten too) | `error: connect to <path> port -2 failed: No such file or directory` |

The log lines were matched to cases by time stamp (`journalctl -o short-precise`). `StreamLocalBindUnlink` and `StreamLocalBindMask` concern sockets that sshd itself creates for remote (`-R`) forwarding and play no part in `direct-streamlocal`. `PermitListen` was not tested (also remote forwarding only). The `AllowTcpForwarding` and `PermitOpen` results were observed on 9.6p1 only; on Fedora's 10.5p1 they were not tested (no configuration change allowed there).

## Hardening (`security.ssh_hardening`, `ubuntu-empty` only, last)

Reproduced as `crates/app/src/wfrun/remote/node.rs:55-230` and `guard.rs` do it, with default parameters (`disable_passwords = true`, `permit_root_login = prohibit-password`, no port):

- Script head as the runner builds it: `set -euo pipefail` and `export SV_DISABLE_PASSWORDS=1`, `SV_PERMIT_ROOT_LOGIN='prohibit-password'` (`crates/workflow/src/params.rs:399-441`: bool as `1`, text single-quoted, no `SV_PORT` because the port has no value), `SV_SESSION_USER='root'`, `SV_SESSION_PORT=22`, `SV_SESSION_AUTH=key`, `SV_GUARD_DIR='/var/lib/senvakara/guard/sv-guard-monspike02-1'` (`crates/workflow/src/session.rs:39`), and `SV_HOST_PKG='apt'`, `SV_HOST_OS_ID='ubuntu'`, `SV_HOST_OS_VERSION='24.04'`, `SV_HOST_INIT='systemd'` (`crates/workflow/src/facts.rs:223`; values assumed, the module does not read them). No `SV_MODULE_DIR` (the module has no files). Scripts run as `bash -euo pipefail <file> </dev/null`, as the launcher does (`remote/script.rs:21`); the Ubuntu variants (`check.sh`, `apply.sh`, `rollback.sh`), not the `.dnf.sh` ones.
- Lifeline: before anything changed, a second root SSH session was opened and kept open with a shell reading commands from a local file; it answered before and after the change (`lifeline still alive after hardening`). (An OpenSSH ControlMaster was tried first; the Git for Windows client could not carry sessions over it.)
- Sequence and results, unit `sv-guard-monspike02-1`:
  1. `check.sh`: exit 10, `.../00-senvakara-hardening.conf does not hold these settings yet.`
  2. ARM (the `ARM` script copied verbatim from `guard.rs:28-41`, run as `sudo -k -S -p '' -- bash -c <script> sv-guard <unit> 180 <rollback file>`; the rollback file is the head + `rollback.sh`, as `node.rs:143` builds it): exit 0; `systemctl list-timers` showed `sv-guard-monspike02-1.timer` due in 2 min 59 s (`rollback_secs = 180`).
  3. `apply.sh` under `timeout 120` (`apply_secs`): exit 0, `sshd reloaded with the new settings.`
  4. `check.sh`: exit 0, `sshd uses these settings.`
  5. A **new** SSH connection, root with the key: signed in, ran DISARM (`guard.rs:44-56`, verbatim): exit 0; the timer was gone and the guard folder emptied. The rollback did not fire.
  6. A password attempt for root (no password offered, `BatchMode`): `Permission denied (publickey).`
- Effect: drop-in `00-senvakara-hardening.conf` with `PermitRootLogin prohibit-password`, `PasswordAuthentication no`, `KbdInteractiveAuthentication no`, `PermitEmptyPasswords no`; `/etc/ssh/sshd_config` unchanged (SHA-256 identical before and after); effective `permitrootlogin without-password`, `passwordauthentication no`, `kbdinteractiveauthentication no`. **Forwarding settings unchanged**: `allowstreamlocalforwarding yes`, `allowtcpforwarding yes`, `disableforwarding no`, `permitopen any`.
- After hardening (key sign-in, as the module requires): streamlocal and exec both passed the full suite as root (median echo 21.18 / 21.15 ms, p95 27.32 / 29.37 ms, 1 MiB at 3.11 / 4.35 MB/s) and as the in-group user (21.63 / 21.15 ms median); the out-of-group user was refused exactly as before. The module does not touch forwarding, so the transport is unaffected by it; the module's port option was not run.

## Framing and handshake (protocol version 1)

Modelled on the RDP helper contract (`rdp-helper/src/ipc.rs:1-41`, mirrored in `crates/app/src/rdpembed/ipc.rs`): the same `u32` little-endian length prefix and tag byte, little-endian integers, `str` as `u16 LE` byte length plus UTF-8, a refused frame on any malformed length. Differences, because the agent is a long-lived peer reached over a network and shared by several requests: a request id in every frame, a version handshake (the helper is the same build as the app and needs none), one cap for both directions instead of 16 KiB in / 4 KiB control / 64 MiB images, streamed answers with an explicit end, cancellation and liveness frames.

```text
u32 LE  length    bytes that follow (kind + id + payload), 5 ..= 1_048_576
u8      kind
u32 LE  id        request id; 0 = the connection itself (handshake, ping, connection error)
...     payload   per kind
```

- **Maximum frame:** 1 MiB (1,048,576 bytes of kind + id + payload), checked before any allocation. A length outside `5..=1 MiB` is a protocol error: the receiver closes the connection, because the stream cannot be resynchronised. Bulk answers are streamed in chunks; the spike used 64 KiB chunks (16 per MiB); one 4 MiB run with 256 KiB chunks on `ubuntu-empty` gave 1.66 / 1.71 / 2.65 MB/s, inside the range of the 64 KiB runs, so the chunk size did not matter on this link.
- **Kinds.** Desktop to agent: `0x01 HELLO`, `0x02 REQUEST`, `0x03 CANCEL`, `0x04 PING`. Agent to desktop: `0x81 WELCOME`, `0x82 RESPONSE`, `0x83 CHUNK`, `0x84 END`, `0x85 ERROR`, `0x86 PONG`, `0x8E MISMATCH`.
- **Handshake.** The desktop speaks first; its first frame must be `HELLO`, id 0: `u16 min`, `u16 max` (protocol versions it accepts), `str client` (e.g. `senvakara/0.5.0`). The agent picks `v = min(desktop.max, agent.max)`; if `v >= max(desktop.min, agent.min)` it answers `WELCOME`: `u16 v`, `u16 agent_min`, `u16 agent_max`, `str agent` (binary version); otherwise `MISMATCH`: `u16 agent_min`, `u16 agent_max`, `str agent`, and closes. Any other first frame gets `ERROR` id 0 and a close. A second `HELLO` is a protocol error.
- **Mismatch offers an update, not an error.** On `MISMATCH` the desktop compares ranges: `agent_max < desktop.min` means the agent is older, so the host's card offers "Update the agent" (re-run the install module with the bundled binary, whose hash the desktop knows); `agent_min > desktop.max` means the desktop is older, so it offers "Update Senvakara". Requests for that host are not sent meanwhile; the agentless source can stand in. Observed on all hosts with `HELLO 2..=3` against an agent speaking `1..=1`.
- **Magic (recommended, not in the spike):** prefix the `HELLO` and `WELCOME` payloads with 4 bytes `SVKA`. The forced-command case showed why: the first bytes of a foreign program were read as a 1.6 GB length and only the size check caught it; a magic turns "something else answered" into a clean, nameable state ("this host forces a command for this key").
- **Request ids.** `u32`, chosen by the desktop, non-zero, increasing per connection, unique while outstanding. The agent refuses a duplicate in-flight id (`ERROR` code 2) and more than 32 in flight (`ERROR` code 3, busy). Answers come in any order; the desktop routes every frame by id (the spike's `client/src/proto.rs` `Mux`). Frames are written whole under one lock, so chunks of different requests interleave only at frame boundaries.
- **Answers.** One-shot: exactly one `RESPONSE` or `ERROR` (`u16 code`, `str message`). Streamed (bulk data, live tail): any number of `CHUNK` frames, then exactly one `END` (`u8 status`: 0 complete, 1 cancelled, 2 failed; `str message`), or an `ERROR` instead of `END`. **A live tail ends** when the desktop sends `CANCEL` with its id (the agent answers `END` status 1; observed within one tail interval), when the agent's source ends (`END` 0) or fails (`END` 2), or when the connection goes. `CANCEL` for an id that already ended is ignored.
- **Dead peer.** Transport: russh `keepalive_interval` 15 s with `keepalive_max` 3 (russh default) ends the SSH connection when the server stops answering, which ends every channel. Application: the desktop sends `PING` (id 0, `u64` nonce, echoed in `PONG`) when it has received nothing for 15 s, also during a quiet tail, and treats 10 s more without any frame as dead: it drops the channel and reopens. The agent closes a connection that sent no frame for 60 s (20 s in the spike) and stops a stream at the first failed write (`EPIPE`, observed) or after a write blocked 30 s (send timeout), so a desktop that vanished costs at most a minute of agent resources, not a stuck thread.
- **Payload encoding (recommendation): JSON with `serde_json`** inside `REQUEST`/`RESPONSE`, `{"method": "...", "params": {...}}` and a typed result; raw bytes in `CHUNK` (log lines, file data). Reasons: `serde_json` is already a direct dependency of five workspace crates (`crates/adapters-github`, `app`, `core`, `storage`, `workflow`), `serde` is a workspace dependency (root `Cargo.toml:14`), so the agent and `monitor-core` add nothing; it is readable in a debug log of the agent; `#[serde(default)]` and unknown-field tolerance let a newer desktop and an older agent within one protocol version add optional fields without a version bump (the version range is for breaking changes only); the hot paths are small (metrics snapshots, counters) or already byte streams. No binary format is in the workspace as a direct dependency (`bincode` 2.0.1 is in `Cargo.lock` only through `typed-index-collections`); adding one is not justified before MON-SPIKE-07 measures message sizes. The spike itself used one method byte plus binary arguments instead of JSON, so it measured framing and transport, not JSON cost.

## Decision (recommended for ADR-044)

1. **Primary transport: `direct-streamlocal@openssh.com`** on the host's existing SSH connection, one long-lived channel per host, multiplexed by request id. It needs no extra process per request, the peer is authenticated by sshd and identified to the agent by `SO_PEERCRED` (uid of the signed-in user), and it worked on Ubuntu 24.04 (9.6p1) and Fedora 45 (10.5p1) stock and after our hardening module.
2. **Fallback: the same frames through one long-lived exec of `senvakara-agent query <socket>`** (stdin/stdout, `query` is a dumb pipe; framing stays end to end). It worked in every sshd refusal tested except a forced command, at the same latency. One exec per request costs a session open each time (median 114 to 250 ms here) and is not recommended.
3. **How the desktop detects which to use.** The channel error cannot say why (always reason 2 "open failed"). Per connection: try streamlocal and HELLO. On an open failure, run the exec fallback once and read its outcome:
   - fallback HELLO succeeds: sshd forbids stream-local forwarding for this user (`AllowStreamLocalForwarding`, `AllowTcpForwarding no`, `DisableForwarding`, `PermitOpen`, `restrict`/`no-port-forwarding`). Use exec for this host until the next new SSH connection, and say so in the host's details ("reached through exec; sshd forbids socket forwarding").
   - `query` exits 3 with `Permission denied`: the signed-in user is not in the agent's group. Offer to add it (a module), do not retry.
   - `query` exits 3 with `No such file or directory`, or the binary is missing (exit 127): the agent is not running or not installed. Offer install/start.
   - fallback answers without the magic: a forced command (`ForceCommand`, `command=`). No transport; say which and stop.
   The result is cached per host and connection, never written back to the host.
4. **Socket location and permissions.** `/run/senvakara/agent.sock`, directory created by the unit (`RuntimeDirectory=senvakara`, mode `0750`, owner `senvakara-agent:senvakara`), socket `0660` in group `senvakara`. Users who may read the agent are members of group `senvakara`; root always can. The kernel enforces this for both transports (observed: the out-of-group user was refused by `connect()` in sshd's child and in `query` alike), and the agent can additionally check the peer uid/gid from `SO_PEERCRED`. Writes (rules, configuration) keep the per-host secret of `MONITORING.md` §10. Not `$XDG_RUNTIME_DIR` (exists only while a session of that user is open) and not `/tmp`.
5. **Client settings.** Set `nodelay = true` on the SSH connection used for monitoring (observed: a small request queued behind another answered 3 to 14 times sooner); this is a change to `crates/adapters-ssh`'s `Config` for a later task, not made here.
6. **Hardening module.** Unchanged by this spike; it does not affect forwarding. A future "lock down forwarding" option must not set `AllowTcpForwarding no` or `PermitOpen` without also breaking the agent; if such an option is ever offered, use `AllowStreamLocalForwarding local` with a `Match Group senvakara` block, or accept the exec fallback.

ADR-044's transport part can move to Accepted with this wording: "`direct-streamlocal` to `/run/senvakara/agent.sock` (0660, group `senvakara`) on one multiplexed channel per host; exec of `senvakara-agent query` as fallback when the channel open fails and the exec succeeds; length-prefixed frames, protocol version range in the first exchange, per this record".

## What the spike left changed

- `ubuntu-empty`: **the hardening stays** (key sign-in as root proven on a new connection before the lifeline closed): `/etc/ssh/sshd_config.d/00-senvakara-hardening.conf` (contents above; password and keyboard-interactive sign-in off, root by key only) and the empty folder `/var/lib/senvakara/guard/` (mode 0700) that the guard's ARM creates and leaves, as the runner would. Removed: the spike's drop-in `01-senvakara-spike02.conf`, the test users `svspike` and `svother` with their homes, the system user/group `svagent`, `/run/senvakara-spike02`, the spike directory under `/tmp` (binary, logs, hardening scripts); no listener runs, no `sv-guard` timer remains, `sshd -t` passes. Nothing of the other agents' work was touched; sshd was reloaded (never restarted) 11 times (9 matrix cases, 1 drop-in removal, 1 by `apply.sh`), which keeps open sessions.
- `ubuntu-app`: nothing. The spike directory under `/tmp` and the listener (run as `nobody`) were removed; `/etc/ssh/sshd_config.d/` still empty; no configuration read except `sshd -T`.
- `fedora`: nothing. The spike directory under `/tmp`, `$XDG_RUNTIME_DIR/senvakara-spike02` and the listener were removed; `sudo` was used only for `sshd -T` and `ausearch`.
- This PC: files only in `tools/spikes/mon-02-transport/` (`out/`, `runs/` ignored), this record, build output in `target/mon-spikes/`, and a throw-away key in the session scratchpad (never on a host after the test users were deleted).

## Not checked here

- **Debian**: no Debian host. Debian 12 and 13 ship OpenSSH 9.2p1 and 10.0p1 (packages.debian.org); same upstream family, but not run.
- Root login and a non-root user outside the socket owner on `fedora`; any configuration change on `fedora` or `ubuntu-app`, so the refusal matrix (including the `AllowTcpForwarding` / `PermitOpen` finding) is from OpenSSH 9.6p1 only, not 10.5p1.
- RHEL family (Rocky, Alma), Ubuntu 22.04, `aarch64` hosts; the `.dnf.sh` variants of the hardening module and its port option.
- A silent network loss (no FIN) and the PING-based detection; the spike client does not send periodic pings, only the agent's idle limit was observed.
- The real agent as a systemd service (`RuntimeDirectory`, sandboxing, SELinux labels of `/run/senvakara/` on Fedora: the Fedora socket here was `user_tmp_t` under the login user's runtime directory, and no AVC was logged; a socket created by a confined service may need policy), and SELinux on the exec path of a confined service.
- JSON payload cost and real message sizes (MON-SPIKE-07); `nodelay` in the production adapter; behaviour with many hosts at once; channel limits per connection (`MaxSessions 10` on all three hosts; how it counts exec and streamlocal channels was not tested).
- The cause of the slower echoes during a streamlocal tail on the VPSes.
- Nothing under `crates/`, `apps/`, `docs/` or `.github/` was changed.
