# API & Agent Contract — Senvakara

**Status:** **proposed**, not an implemented API. This describes application ↔ Linux host agent communication if a custom agent API is chosen. SSH/SFTP/ADB/RDP remain separate protocols; never imply they are HTTP endpoints. No public cloud API in MVP.

## 1. Boundary and trust

Desktop core is client. Linux host agent is authenticated remote service. Transport candidate: **mutual authenticated encrypted channel** (e.g., mTLS gRPC or appropriately authenticated WebSocket) or **SSH tunnel**. Final mechanism pending PoC/ADR. Raw ADB port must not be publicly exposed.

Discovery advertisements are untrusted until identity/pairing is complete. All actions require authorization and permissions scoped to host, user and operation. Auth failures must not reveal sensitive details.

## 2. Versioning

- Protocol version sent in handshake; capabilities negotiated.
- Unsupported commands return `UNSUPPORTED_CAPABILITY`, not an unexplained timeout.
- Add fields compatibly; breaking messages require major version increment.
- Idempotency tokens recommended for requests that may be retried; installs/commands never blindly retried after ambiguous result.

## 3. Common envelope (illustrative JSON, not wire format mandate)

```json
{
  "protocol_version": "0.1-draft",
  "request_id": "uuid",
  "operation": "host.get_info",
  "host_id": "host-fedora-01",
  "payload": {}
}
```

Responses conceptually include `request_id`, `ok`, `result` or `error`. Use structured error codes:

`UNAUTHENTICATED`, `UNAUTHORIZED`, `HOST_OFFLINE`, `DEVICE_OFFLINE`, `ADB_UNAUTHORIZED`, `ROUTE_STALE`, `UNSUPPORTED_CAPABILITY`, `TIMEOUT`, `CANCELLED`, `CONFLICT`, `INVALID_INPUT`, `INTERNAL_ERROR`.

## 4. Capability / inventory operations (proposed)

| Operation | Input | Output | Safety |
|---|---|---|---|
| `agent.hello` | client version, negotiated capabilities | agent version, supported capabilities | authenticated after pairing |
| `host.get_info` | host ID | OS/version, uptime, non-sensitive metadata | read-only |
| `host.get_metrics` | host ID, interval/fields | CPU/RAM/storage/network | rate-limit; not high-frequency by default |
| `devices.list` | host ID | devices with host-local ADB selectors and auth states | output only authorized devices |
| `devices.watch` | host ID | discover/connect/disconnect events | reconnect and event ordering |
| `operations.cancel` | operation/request ID | cancel acknowledged/too late | idempotent where possible |

## 5. Android action contracts

All actions require **host ID + host-local device selector + verified route ID**. No unqualified ADB commands.

```json
{
  "protocol_version": "0.1-draft",
  "request_id": "run-123",
  "operation": "android.install_apk",
  "host_id": "host-fedora-01",
  "payload": {
    "device_id": "android-b",
    "route_id": "route-fedora-usb-b",
    "expected_transport_identifier": "ADB_HOST_LOCAL_SERIAL",
    "artifact_ref": "staged-upload-456"
  }
}
```

Proposed operations: `android.get_info`, `android.shell` (strict consent/restrictions), `android.install_apk`, `android.uninstall_package`, `android.logcat.start`, `android.file.push`, `android.file.pull`, `android.screenshot`, `android.mirror.start` (transport for media may be separate).

**Shell cautions:** arbitrary shell commands are sensitive; authenticated ownership, explicit user initiation, duration/output bounds, and sanitization are mandatory. Never allow a generic unauthenticated remote command API.

## 6. Host process and workflow operations

For MVP, terminal/SSH/SFTP should preferably use their native SSH connection, not duplicated agent endpoints. Later operations may include `process.start_allowed`, `process.cancel`, `artifact.upload/download`, and `workflow.step_status` with strict allowlists and capability checks. Avoid accepting a raw `cmd` string from arbitrary clients.

## 7. Event schema (conceptual)

```json
{
  "event_id": "evt-001",
  "host_id": "host-fedora-01",
  "type": "device.route_state_changed",
  "timestamp": "2026-11-21T00:00:00Z",
  "payload": {"route_id": "route-fedora-usb-b", "state": "unavailable"}
}
```

Events include monotonic per-host sequence/epoch if implemented; on reconnect client must request a **fresh authoritative snapshot** rather than trust stale events. Event schemas must be bounded and redact secrets.

## 8. Streaming / transfers

- PTY, SFTP, RDP/VNC, scrcpy and logcat have different performance, auth and flow-control needs.
- Specify bounded buffers, cancellation, EOF/error semantics and per-stream identifiers.
- Large files stream/chunk; don't embed APK binary into JSON control messages.
- Compare checksums/size for staged artifacts; inspect paths and restrict traversal.
- No direct public ADB server or remote desktop listener by default.

## 9. Pairing and rotation (pending ADR)

Candidate flow: user initiates pair against discovered/manual host → sees verifiable agent identity/fingerprint → approves scope → client and agent persist trust material in appropriate OS-protected store → session is encrypted and mutually authenticated → revocation/rotation supported. Details and cryptographic algorithm selection must use established libraries and security review.

## 10. Error handling and retries

- Network timeouts and `HOST_OFFLINE` may use bounded reconnect.
- Unauthorized state triggers re-authorization, not automatic insecure bypass.
- `ROUTE_STALE` forces a fresh device snapshot; do not target same serial on another host blindly.
- Never auto-replay commands such as install/uninstall/shell if execution outcome is unknown.

## 11. API verification gates

Authenticated inventory, revoked trust, malformed requests, stale route, two identical phones, oversized inputs, slow consumers, cancel during transfer, unsupported agent version, dropped connection and no exposed service without auth. See `TESTING.md` and `SECURITY.md`.

## 12. Monitoring agent protocol, version 1 (MON-IMPL-34, ADR-044)

**Status:** implemented in `crates/monitor-core/src/protocol.rs` (shared by the agent and the desktop) and served by `apps/senvakara-agent`. Sections 1 to 11 above remain proposals for other agents; this section is the contract of the monitoring agent. The framing is the one MON-SPIKE-02 tried on Ubuntu 24.04 and Fedora 45 (`tools/spikes/MON-SPIKE-02-transport.md`).

### 12.1 Transport

- The agent listens on a Unix socket only: `/run/senvakara/agent.sock` by default (`socket_path` in its configuration), mode `0660`, in a directory the systemd unit creates with mode `0750`. Root and the members of the socket's group may connect; the kernel enforces it. No TCP port is opened and the agent never connects out; its unit allows `AF_UNIX` sockets only (ADR-057). It connects to two other sockets: the hub's (`/run/senvakara-hub/hub.sock`, 13.1), only when the desktop asks a `hub.*` method and to collect the hub's notices, and the read-only Docker gate's (`docker_gate_socket`, default `/run/senvakara-gate/docker.sock`, installed by `monitoring.agent` with Docker; mode `0600`, owned by the agent's user, so members of the agent's group cannot reach Docker through it, MON-IMPL-51), for container logs, the container list and container events, one `GET` per connection within the gate's allow-list (12.10).
- The desktop reaches the socket through the host's existing SSH connection with a `direct-streamlocal@openssh.com` channel, one long-lived channel per host shared by all requests.
- **Fallback:** when sshd refuses that channel, one long-lived SSH exec of `senvakara-agent query [--socket PATH]` carries the same bytes on its stdin and stdout. `query` connects to the socket as the signed-in user and copies bytes both ways without reading them. Exit status: `0` after the agent closed, `3` when the socket refused the connection (stderr: `query: cannot connect to <path>: <reason>`, for example `Permission denied (os error 13)` when the user is not in the group, `No such file or directory` when no agent runs), `2` on a system without Unix sockets.
- A forced command (`ForceCommand`, `command=` in `authorized_keys`) leaves no transport; the desktop recognises it because the first answer lacks the magic (12.3).

### 12.2 Frames

```text
u32 LE  length    bytes that follow (kind + id + payload), 5 ..= 1_048_576
u8      kind
u32 LE  id        request id; 0 = the connection itself
...     payload   per kind
```

- One limit for both directions: 1 MiB of kind, id and payload. A length outside `5..=1 MiB` or an unknown kind byte is a protocol error: the receiver sends `ERROR` with id 0 if it can and closes, because the stream cannot be brought back into step. The length is checked from its four bytes, before anything is allocated.
- Integers are little-endian. A text field in a binary payload is a `u16` byte length followed by UTF-8 (at most 65,535 bytes; a sender cuts longer text at a character boundary). Bytes after the last field a version defines are ignored.
- Frames are written whole; answers of several requests interleave only at frame boundaries.

| Kind | Byte | Direction | Id | Payload |
|---|---|---|---|---|
| `HELLO` | `0x01` | desktop → agent | 0 | `SVKA`, `u16 min`, `u16 max`, text client |
| `REQUEST` | `0x02` | desktop → agent | request | JSON (12.4) |
| `CANCEL` | `0x03` | desktop → agent | request | empty |
| `PING` | `0x04` | desktop → agent | 0 | `u64 nonce` |
| `WELCOME` | `0x81` | agent → desktop | 0 | `SVKA`, `u16 version`, `u16 agent_min`, `u16 agent_max`, text agent |
| `RESPONSE` | `0x82` | agent → desktop | request | JSON |
| `CHUNK` | `0x83` | agent → desktop | request | JSON (per method) |
| `END` | `0x84` | agent → desktop | request | `u8 status` (0 complete, 1 cancelled, 2 failed), text message |
| `ERROR` | `0x85` | agent → desktop | request or 0 | `u16 code`, text message |
| `PONG` | `0x86` | agent → desktop | 0 | the `PING`'s nonce |
| `MISMATCH` | `0x8E` | agent → desktop | 0 | `SVKA`, `u16 agent_min`, `u16 agent_max`, text agent |

### 12.3 Handshake and versions

- The desktop speaks first; its first frame must be `HELLO` with id 0. `SVKA` (4 bytes) starts every `HELLO`, `WELCOME` and `MISMATCH` payload, so a peer whose first answer lacks it is not an agent (a forced command, a banner). MON-SPIKE-02 recommended the magic for `HELLO` and `WELCOME`; it is on `MISMATCH` too, because that is the other possible first answer.
- The agent picks `v = min(desktop.max, agent.max)`; if `v >= max(desktop.min, agent.min)` (and both ranges are non-empty and start at 1 or later) it answers `WELCOME` with `v`, otherwise `MISMATCH` with its own range, and closes. `negotiate` in `protocol::handshake` is the one implementation.
- **A mismatch offers an update, not an error:** `agent_max < desktop.min` means the agent is older ("Update the agent"), `agent_min > desktop.max` the desktop ("Update Senvakara"); `Mismatch::older` decides. This build speaks version 1 only.
- Any other first frame, a second `HELLO`, or a frame kind the agent sends is answered by `ERROR` id 0, code 1, and the connection ends.

### 12.4 Requests and answers

- Request ids are chosen by the desktop, non-zero, unique while in flight. A duplicate in-flight id gets `ERROR` code 2; more than 32 requests in flight on one connection get code 3. Answers come in any order. An id is free again before its last frame is sent.
- A one-shot answer is exactly one `RESPONSE` or `ERROR`. A streamed answer is any number of `CHUNK` frames, then exactly one `END`, or an `ERROR` instead.
- `CANCEL` stops a stream: the agent answers `END` status 1 at its next page (500 rows). A `CANCEL` for an id that has ended is ignored. The desktop waits at most 5 s for that `END`, whatever else comes first, and then gives the request up as cancelled.
- `REQUEST` payload: `{"method": "...", "params": {...}}`. Unknown fields are ignored and optional fields have defaults, so fields can be added within a version; the version range is for breaking changes only.

| Method | Params | Answer |
|---|---|---|
| `agent.info` | none | `RESPONSE` `{"version", "protocol": {"min", "max"}, "roles": [...], "uptime_secs", "sample_interval_secs", "store": {"bytes", "cap_bytes", "series"}}` |
| `series.list` | none | `RESPONSE` `{"series": [{"name", "first_seen", "last_seen", "unit", "scale"}]}`, sorted by name (12.8) |
| `series.read` | `{"name", "from", "to", "tier": "auto" \| "raw" \| "1m" \| "15m"}` (`tier` defaults to `auto`) | `CHUNK`s `{"tier", "step_secs", "points": [[ts, min, max, mean, count], ...]}`, then `END` |
| `events.since` | `{"cursor": 0, "limit": 500}` (both optional; `limit` at most 500) | `RESPONSE` `{"events": [{"seq", "ts", "kind", "body"}], "next_cursor", "dropped", "cursor_reset"}` |
| `rules.put` (write) | `{"auth", "version", "rules": [{"rule", "subjects"}]}` | `RESPONSE` `{"version", "rules", "unsupported": [rule ids]}` (12.9) |
| `rules.get` | none | `RESPONSE` `{"version", "rules": [{"id", "version", "signal", "enabled", "supported", "muted_until_ms"}], "states": [{"rule", "state"}]}` |
| `alerts.ack` (write) | `{"auth", "rule", "subject"}` (`subject` optional: every subject) | `RESPONSE` `{"changed"}` |
| `alerts.mute` (write) | `{"auth", "rule", "subject", "until_ms"}` (`subject` optional: the whole rule; `until_ms` absent or null unmutes) | `RESPONSE` `{"changed"}` |
| `sources.put` (write) | `{"auth", "version", "sources": [{"id", "app", "component", "target"}]}` | `RESPONSE` `{"version", "sources"}` (count) (12.10) |
| `sources.get` | none | `RESPONSE` `{"version", "sources": [{"id", "state", "detail", "lines", "saved_at"}]}` |
| `logs.search` | `{"query", "sources", "from", "to", "max_lines"}` (`query` and `sources` optional: everything; `max_lines` defaults to 500, at most 5,000) | `CHUNK`s `{"source", "lines": [LogLine], "truncated"}`, then `END` |
| `logs.recent` | `{"source"}` | `RESPONSE` `{"recent": [LogLine], "excerpts": [[LogLine]]}` |
| `containers.list` | none | `RESPONSE` `{"gate": "starting" \| "ok" \| "absent" \| "denied" \| "failed", "detail", "containers": [{"id", "name", "image", "state", "status", "created", "health"?, "restarts_15m", "oom_events"}]}` (12.10) |

- Times are Unix seconds, except the rule fields named `_ms` (Unix milliseconds, as `monitor_core::rules`). Roles are `collector`, `hub_uptime`, `hub_errors`.
- `series.read` returns the points with `from <= ts <= to`. A raw point has `min == max == mean` and `count == 1`; a roll-up point covers `count` samples from `ts` on, so a count below the bucket's capacity shows a gap. `auto` picks the finest tier that still holds data at `from`, else the tier that reaches furthest back.
- `events.since`: ask again with `next_cursor` until `events` is empty, and keep the last `next_cursor` across connections: an event is read once. Events are kept 180 days and at most the newest 10,000; `dropped` counts events after the cursor that were pruned before they were read. A cursor past every event the store ever recorded (the agent's store was replaced) sets `cursor_reset` and reads from the oldest event kept. Kinds: `collector.unsupported` (12.8) and `alert.*` (12.9).

### 12.5 Errors

| Code | Name | Sent when |
|---|---|---|
| 1 | Protocol | a frame broke the protocol; id 0, the connection ends |
| 2 | DuplicateId | the id is already in flight |
| 3 | Busy | more than 32 requests in flight, or the agent already serves its maximum of connections (id 0, then close; `max_connections`, default 8) |
| 4 | UnknownMethod | the method is not known to this agent, or its role is not enabled (the log methods need `collector`) |
| 5 | BadParams | the payload is not JSON, or the params have the wrong shape or `from > to`, or a rule set or source list is older than the stored one or breaks a limit (12.9, 12.10), or a search query does not parse |
| 6 | NotFound | no series has that name, no rule has that id, or no source has that id |
| 7 | Unauthorized | a write request without the right per-host secret (12.6) |
| 8 | Internal | the agent failed while answering (for example its store) |

Messages are plain text for a log or a details line, never markup.

### 12.6 Write requests and the per-host secret

The write methods (`rules.put`, `alerts.ack`, `alerts.mute`, `sources.put`; more in later tasks) carry the per-host secret set at install (`MONITORING.md` §10); the agent checks it before anything else:

- At install the desktop draws 32 random bytes, keeps them in the OS credential store (the desktop side is a later task) and writes only `SHA-256("senvakara-agent-secret-v1\n" || secret)` as 64 hex characters into the agent's configuration (`secret_sha256`). The configuration may be read by the agent's group; it holds nothing that can be sent.
- A write request carries the secret in its params as `"auth": {"secret": "<64 hex characters>"}` (`protocol::WriteAuth`).
- The agent hashes what it received and compares the two hashes over all 32 bytes in constant time (`SecretHash::matches`); a malformed secret is refused at once (its format is public). A mismatch is `ERROR` code 7 and changes nothing.

### 12.7 Liveness

- The desktop sends `PING` (id 0, any nonce) when it has received nothing for 15 s, and drops the channel after 10 s more without any frame. Only whole frames count: a frame dripped byte by byte, or announced longer than it is, ends the channel the same way.
- Desktop bounds on what an agent sends (MON-IMPL-52): the handshake must end within 10 s and a one-shot answer within 20 s; a stream may go 45 s without a frame; one `series.read` may take at most 60 s and 200,000 points, then it is cancelled. What came instead of a handshake is kept as at most 512 bytes of cleaned text. Numbers from the agent are not trusted for arithmetic (a rules version of `u64::MAX` saturates).
- The agent closes a connection that sent no frame for 60 s; the desktop must therefore send at least a `PING` every 60 s, also while a stream is running. The agent gives up a stream whose write has been blocked for 30 s.

### 12.8 Series names, units and scales (MON-IMPL-35)

- A series name is `<subject>/<signal>` (`senvakara_monitor_core::model::SeriesKey`): subjects `host`, `disk:<device>`, `net:<interface>`, `unit:<unit>`, `container:<12 hex digits>`, `source:<source id>` (12.10). Units that live for one login or one command (`session-*.scope`, `run-*`, `systemd-coredump@*`), loop and RAM devices, `lo` and `veth*` get no series.
- The store keeps integers. A point's `min`, `max` and `mean` divided by the series' `scale` give the measurement in its `unit`: `percent` and `load` have scale 100 (hundredths), `seconds` 1 except `access.slowest_ms` (1000, milliseconds), `bytes`, `bytes_per_sec` and `count` 1. `series.list` gives both per series; `protocol::series_unit` is the one table. `unit` is absent and `scale` 1 for a name the table does not know.
- Host collector, every sample interval: the host card's series as the agentless source computes them (`cpu.percent`, `cpu.count` (the `cpuN` lines of `/proc/stat`), `memory.used`, `memory.limit`, `swap.used`, `swap.total`, `disk.used` and `disk.total` of `/`, `net.rx_rate` and `net.tx_rate` over every interface but `lo`, `uptime`, `load.1m`); per disk `disk.read_rate`, `disk.write_rate`, `disk.busy`; per interface `net.rx_rate`, `net.tx_rate`; `pressure.cpu`, `pressure.memory`, `pressure.io` as the share of the interval some task stalled (from the `total` field); per block-device filesystem `disk:<device>/disk.used` and `disk.total` (from `statvfs`, used = total minus free, as `df`). Rates need two ticks; none is given across a host restart.
- Cgroup collector, every sample interval, for `system.slice/*.service`, `system.slice/docker-<id>.scope` and `docker/<id>`: `memory.used`, `memory.no_cache`, `memory.limit` (when not `max`), `pids`, `memory.max_events` and `memory.oom_kills` (the kernel's running counts), and from the second tick `cpu.percent` (100 is one core), `disk.read_rate`, `disk.write_rate`, `pressure.*` (`cgroup::usage_rates`).
- Log followers (12.10), written every five seconds: per source `source:<id>/log.errors` and `log.warnings` (lines of level error or worse, and of level warning, whose counts were committed in the sample interval starting at the point; several commits add up in one point), or for an access log `access.requests` (requests, the same way), `access.server_error_percent` (share of 5xx answers among the requests of the five minutes before the point) and `access.slowest_ms` (slowest `request_time` of those five minutes, when the format gives it); `host/security.ssh_failed_logins_5m` (failed SSH logins of the five minutes before the point). A roll-up point of a count gives the total as `mean * count`.
- A host whose cgroups are v1 or hybrid gets one event, once per store: kind `collector.unsupported`, body `{"collector": "cgroups", "layout": "v1" | "hybrid" | "unknown", "message"}`, and no unit or container series.

### 12.9 Rules on the host (MON-IMPL-37, ADR-048)

- `rules.put` replaces the whole rule set of the host. `version` is the desktop's number for the set: an older one than stored is refused (code 5), the same one replaces it again. Each entry is a `monitor_core::rules::Rule` (JSON as that type writes it) plus `subjects`: the agent subjects it covers (`host`, `disk:<device>`, `unit:<unit>`, ...), translated by the desktop from the rule's scope; absent or null covers every subject that reports the signal. Limits: 500 rules, ids of 1 to 128 bytes and unique, 256 subjects per rule. States of rules that are gone, or of subjects a rule no longer covers, are deleted without an event.
- The agent evaluates a rule only when it observes its signal; the others are kept, listed in `unsupported` and in `rules.get` with `supported: false`, for the desktop or the hub. Observed now: every series signal of 12.8 (by its signal part, value in the signal's unit, so `cpu.percent` 12.5, subject the series' subject), and `disk.used_percent` (used / total of each block-device filesystem, subject `disk:<device>`); the default rule `memory_pressure` reads the series signal `pressure.memory`. With the log followers (12.10) also `security.ssh_failed_logins_5m` (subject `host`) and `access.server_error_percent` (subject `source:<id>`). Of the default rules this covers `disk_nearly_full`, `memory_pressure`, `ssh_login_burst` and `server_errors`; `new_listening_port` and `account_or_key_change` need listener and account snapshots the agent does not take yet; `service_down`, `restart_loop` and the rules of the hub and the desktop are not evaluated here.
- After every sample tick each supported rule runs the state machine of `monitor_core::rules::evaluate` for each covered subject; an observation is given once, so ticks without a new one count as silence (No data). Each transition is an event, written in the same transaction as the state after it: kind `alert.started_firing`, `alert.resolved`, `alert.repeat_due`, `alert.no_data_started` or `alert.no_data_ended`, `ts` the transition's time in seconds, body the `Transition` (`{"rule", "subject", "kind", "at_ms", "severity", "value", "notify"}`). The desktop notifies for `notify: true` only. It folds a transition only for a rule it gave this host in `rules.put` and, where that rule names subjects, for one of them; it clamps `at_ms` to the last 30 days, refuses a page whose `next_cursor` goes back (without `cursor_reset`) or exceeds `i64::MAX` before anything on it is folded, does not notify again for a subject already firing, and sums more than five alerts of one sync in one notification (MON-IMPL-51). The desktop keeps `disk_nearly_full` itself and never gives it to an agent: it judges the root file system with the host as subject, while the agent judges each disk as `disk:<device>`, so no alert could be handed between the two.
- `rules.get` gives every state as `monitor_core::rules::RuleState` (at most 2,000). States are saved when their phase, mute, rule version or the baseline of a `changed` rule moves, and otherwise every five minutes, so after a restart the agent continues a hold or an alert where it stopped.
- `alerts.ack` acknowledges the open alert of the rule for the subject, or for every subject; `changed` counts the alerts acknowledged. Reminders stop until it resolves. `alerts.mute` with a subject mutes that subject (starting a state if it had none); without one it sets the rule's `muted_until_ms`, which the next `rules.put` replaces. A muted rule keeps moving and records every transition with `notify: false`. An unknown rule id is code 6.

### 12.10 Log sources, positions and search (MON-IMPL-36)

- `sources.put` replaces the whole source list of the host; `version` works as in `rules.put`. A source is `{"id", "app", "component", "target"}`: `id` 1 to 64 of `a-z`, `0-9`, `-`, `_`, unique; `app` and `component` label its lines; `target` is one of `{"kind": "journald", "unit"}` or `{"kind": "journald", "identifiers": [1 to 8 syslog identifiers]}`, `{"kind": "container", "name"}` (through the Docker gate when it answers, whatever log driver Docker reads; else its entries in the journal, the `journald` log driver) and `{"kind": "file", "path", "access"}` (an absolute path without empty, `.` or `..` parts, not under `/proc`, `/sys` or `/dev`; `access: true` reads it as an nginx or Caddy access log too). On Linux a file is opened without following a symbolic link in its last part and without blocking (`O_NOFOLLOW | O_NONBLOCK`), and anything but a regular file (a link, a FIFO, a device) is refused before a byte is read; the source is then `failed` and its detail says why. A link in an earlier part of the path is still followed (MON-IMPL-51). Names are checked with `monitor_core::logquery`'s validators and reach `journalctl` only as single arguments, never through a shell. At most 32 sources. A source whose target is unchanged keeps its position; a removed or changed one loses it.
- Each source is followed by its own thread. A journal source runs `journalctl --follow --output=json` from the saved cursor (`--after-cursor`), or from now on the first start. A file source is read by device, inode and offset every second: a rotation (the path names another inode) reads the old file to its end, final line without a newline included, then the new one from its start; a truncation (smaller, or the bytes before the offset changed) starts again at 0; after a restart a saved inode found at `<path>.1` is read to its end first. No line is counted twice and, short of a rotated file removed before the agent read it, none is skipped.
- A container source is read through the Docker gate with `GET /containers/<name>/logs?follow=1&stdout=1&stderr=1&timestamps=1` and `since` (Unix seconds with nine decimals) from the saved position, or `tail=0` on the first start. Docker's `since` includes lines of exactly that time, so the position keeps the time of the last counted line and how many lines of that time were counted, and a re-attach skips them. The answer head must arrive within 10 s and be at most 16 KiB; a frame of Docker's stream format is at most 1 MiB. A stream that ends (the container stopped) is attached again after 2 s, doubling up to 60 s while no line comes; a container Docker does not know is `missing`. Without a gate socket the container's journal is read for 60 s, then the gate is asked again; switching between the two starts with new lines, so none is counted twice.
- Every five seconds the agent writes, in one transaction, each source's position after its last counted line and the counts of the lines before it (12.8): after a crash or a restart it reads again exactly the lines whose counts were not written.
- `sources.get` gives each source's `state`: `starting`, `following`, `missing` (the file does not exist yet), `needs_root` (the agent's user may not read it), `needs_docker_gate` (no Docker gate and no journal entry of the container yet: it logs through another driver), `failed`; `detail` is one plain sentence; `lines` counts lines read since the agent started; `saved_at` is when the position was last written. A built-in follower of the `sshd`, `sshd-session` and `sudo` journal entries comes last under the id `builtin:security`; it reads five minutes back at every start and saves no position.
- `logs.search` reads each named source (all configured ones when `sources` is empty) for `from <= time < to` and sends the lines that match `query` (the `logquery` filter language) as `CHUNK`s of at most 200 lines, one source after the other, then `END`. A journal source reads the newest 100,000 entries of the range, a container source the same through the gate (`since`, `until`, `tail=100000`) or, when the gate does not answer, from the journal, a file source its last 16 MiB (the current file only, not rotated ones), each for at most 30 s; `truncated: true` on a source's last chunk says it was not read to its end. `max_lines` caps the lines of the whole search. `CANCEL` stops it with `END` status 1. Nothing is indexed or stored: lines leave the host only in these answers.
- `logs.recent` gives a source's last 32 lines and up to four excerpts of ten lines before and after its latest errors, messages cut at 512 bytes; they live in memory only and start empty at every start.
- `containers.list` answers from a table one thread keeps: Docker's list (`/containers/json?all=1`, at most 8 MiB) every 60 s, and between two lists the container events (`/events` filtered to the container events of the gate's list) from the last event seen, so a re-attach counts no event twice. `restarts_15m` counts starts after a stop or crash in the last 15 minutes, `oom_events` out-of-memory events since the agent started, `health` the last `health_status` event. At most 500 containers, sorted by name. Without the gate the list is empty and `gate` and `detail` say why. Container resource use still comes from cgroups (12.8). Containers in this table do not feed rules (12.9).
- The log methods and `containers.list` need the `collector` role; without it they are code 4.
## 13. Hub methods and the intake listener (MON-IMPL-42 to 48 and 50, ADR-047)

**Status:** implemented in `crates/monitor-core/src/protocol/hub.rs` (types) and `apps/senvakara-agent/src/hub/` (the hub roles). The frames, errors, write secret and liveness of section 12 apply unchanged. A hub is the same binary run as `senvakara-agent hub` in a service of its own, `senvakara-hub`, under its own user (ADR-057, MON-IMPL-56); the desktop still talks to the agent only, which forwards every `hub.*` request to it (13.1).

### 13.1 What a hub adds to section 12.1

- **Its own service (ADR-057):** `monitoring.hub` installs `senvakara-hub.socket` and `senvakara-hub.service`. The service runs `senvakara-agent hub --config /etc/senvakara/hub.json` as the system user `senvakara-hub` and gets the listening socket `/run/senvakara-hub/hub.sock` from the socket unit on its stdin (`Accept=no`). The socket belongs to the agent's user with mode `0600`, so only the agent (and root) may connect; members of the agent's group may not. The hub reads only its hub file and its data folder `/var/lib/senvakara-hub` (0700): host logs, the journal, the agent's data and socket, the Docker gate and `docker.sock` are out of its reach, and it is in no extra group. The collector never runs a hub: `agent.json` with a hub role and `run --hub-config` are refused.
- **How the desktop reaches it:** unchanged on the wire. The desktop sends `hub.*` requests to the agent (12.1). The agent refuses a write without the right per-host secret (code 7) and the internal `hub.notices.since` (code 4) before it connects; otherwise it opens one connection to the hub socket per request, sends HELLO, then the request under its own id, and passes every `CHUNK`, `RESPONSE`, `END` or `ERROR` back under the desktop's id. A desktop `CANCEL` is passed on; the agent pings the hub every 15 s, and a hub silent for 45 s, or that does not answer the handshake within 10 s, ends the request with `ERROR` code 8 (or `END` status failed after chunks). Without a hub (no socket, or nothing listening) every `hub.*` method answers code 4, "no hub runs on this host", as on an agent without hub roles before. The hub checks the write secret again: `hub.json` holds a copy of the agent's `secret_sha256`.
- **Roles:** `agent.info` lists the agent's roles plus the hub's, as the hub gave them at the agent's last notice pull (13.5); with no hub they are left out.
- With a hub role on, the hub opens **one** TCP listener, on `<intake_bind>:<intake_port>` (default `127.0.0.1:8790`), for the intake paths only (13.6), and it connects out for uptime checks. Its unit allows loopback only; the drop-in `senvakara-hub.service.d/network.conf` adds `IPAddressAllow=any` with uptime checks, or the trusted proxies when the intake is bound off loopback.
- **Hub file:** `/etc/senvakara/hub.json` (mode 0640, `root:senvakara-hub`) holds `roles` (a non-empty list of `hub_uptime` and `hub_errors`), `secret_sha256` and the hub keys only: `hub_store_cap_mb`, `hub_check_workers`, `intake_bind`, `intake_port`, `intake_workers`, `intake_queue`, `intake_trust_forwarded_for`, `intake_trusted_proxies`, `errors_project_quota_mb`, `sourcemaps_cap_mb`; any other key is refused, and so is a file that group or others may write. `senvakara-agent check-hub [--config PATH]` checks it without starting anything; an agent older than ADR-057 answers it with a usage error (exit 2), which is how `monitoring.hub` tells it needs `monitoring.agent` first.
- **Bind and proxies:** `intake_bind` is loopback by default; an unspecified, multicast or broadcast address is refused. `intake_trusted_proxies` (default `["127.0.0.1", "::1"]`, 1 to 16 addresses) names the reverse proxies in front of the intake. A bind off loopback needs at least one proxy that is not loopback, and then only loopback peers and those proxies may connect: anyone else is closed unread. The intake is published through a proxy or tunnel that exposes only `/hb/` and `/api/`, never by a public bind.
- Hub data lives in its own SQLite file, `/var/lib/senvakara-hub/hub.db` (13.7).
- Incident and issue notices reach the agent's event log through the agent's pull; the desktop reads them with `events.since` like every other event (13.5).

### 13.2 Methods

Every hub method starts with `hub.`. Read methods are open to whoever may use the socket; write methods (marked **W**) carry `"auth": {"secret": ...}` as in 12.6 and are refused with code 7 before anything is done. A method of a role that is off answers code 4; on a host where no hub runs every `hub.*` method answers code 4. `hub.notices.since` `{"cursor", "limit"}` (`limit` default 500, held to 1 to 500) is the agent's own method on the hub socket (13.5); the agent never forwards it from the desktop (code 4). Times are Unix **milliseconds** in this section.

| Method | Role | Params | Answer |
|---|---|---|---|
| `hub.checks.put` **W** | uptime | `{"auth", "version", "checks": [CheckSpec]}` (at most 500) | `RESPONSE` `{"version", "checks"}` as stored, heartbeat tokens left out |
| `hub.checks.get` | uptime | none | same as `hub.checks.put` |
| `hub.status` | uptime | none | `RESPONSE` `{"checks": [{"id", "name", "kind", "status": "unknown" \| "up" \| "down", "last": CheckResult?, "open_incident": Incident?, "days_left"?, "paused"?}]}` (`paused` only when true) |
| `hub.results.read` | uptime | `{"check_id", "from_ms", "to_ms", "tier": "auto" \| "raw" \| "hour"}` | `CHUNK`s `{"tier", "results": [CheckResult]}` (1,000 each) or `{"tier", "hours": [Hour]}` (500 each), then `END` |
| `hub.incidents` | uptime | `{"check_id"?, "before_id"?, "limit"}` (`limit` 1 to 500, default 500) | `RESPONSE` `{"incidents": [Incident], "next_before_id"?}`, newest first |
| `hub.availability` | uptime | `{"check_id", "from_ms", "to_ms"}` | `RESPONSE` `{"source": "raw" \| "hour", "from_ms", "to_ms", "counted": {"up_ms", "down_ms", "no_data_ms", "maintenance_ms"}, "percent"?, "rows"}` |
| `hub.maintenance.put` **W** | uptime | `{"auth", "windows": [{"check_id"?, "window", "label"}]}` (at most 200) | `RESPONSE` `{"windows"}` |
| `hub.maintenance.get` | uptime | none | `RESPONSE` `{"windows"}` |
| `hub.signals` | either | none | `RESPONSE` `{"signals": [{"subject", "signal", "value": {"number": n} \| {"text": s}}]}` |
| `hub.projects.create` **W** | errors | `{"auth", "name"}` (1 to 100 characters, no control characters) | `RESPONSE` `{"project_id", "public_key", "envelope_path"}` |
| `hub.projects.list` | errors | none | `RESPONSE` `{"projects": [{"id", "name", "created_ms", "public_keys"}]}` |
| `hub.projects.delete` **W** | errors | `{"auth", "project_id"}` | `RESPONSE` the list; keys, issues and events go with it |
| `hub.projects.key_add` **W** | errors | `{"auth", "project_id"}` (at most 10 keys) | `RESPONSE` like `hub.projects.create` |
| `hub.projects.key_remove` **W** | errors | `{"auth", "project_id", "public_key"}` | `RESPONSE` the list |
| `hub.issues.list` | errors | `{"project_id", "state"?: "unresolved" \| "resolved" \| "ignored", "sort": "last_seen" \| "count", "limit", "offset"?, "text"?}` (`limit` 1 to 5,000, default 500; `offset` 0 to 100,000; `text` at most 200 bytes) | `CHUNK`s `{"issues": [Issue], "offset"}` (200 each, fewer when their JSON would not fit in one frame), then `END` |
| `hub.issues.get` | errors | `{"issue_id", "events"}` (0 to 31, default 10) | `RESPONSE` `{"issue": Issue, "events": [{"id", "event_id", "received_ms", "level", "release"?, "environment"?, "size", "first"}]}`, newest first, then the first event |
| `hub.events.get` | errors | `{"id"}` (row id from `hub.issues.get`) | `RESPONSE` `{"id", "issue_id", "project_id", "received_ms", "trimmed": [...], "event": Event}` |
| `hub.issues.set_state` **W** | errors | `{"auth", "issue_id", "action": "resolve" \| "ignore" \| "reopen"}` | `RESPONSE` the Issue |
| `hub.sourcemaps.token` **W** | errors | `{"auth", "project_id"}` | `RESPONSE` `{"project_id", "upload_token"}`; the project's previous token stops working |
| `hub.sourcemaps.list` | errors | `{"project_id", "release"?}` | `RESPONSE` `{"project_id", "releases": [ReleaseMaps], "maps": [SourceMapRow], "truncated", "total_bytes", "cap_bytes", "has_token", "event_bytes"}` |
| `hub.sourcemaps.delete` **W** | errors | `{"auth", "project_id", "release"}` (`""` is the maps uploaded without a release) | `RESPONSE` like `hub.sourcemaps.list` |

- **CheckSpec:** `{"id"` (1 to 64 of `A-Z a-z 0-9 - _`), `"name"`, `"interval_secs"` (20 to 86,400, default 60), `"timeout_secs"` (1 to 60, below the interval, default 10), `"window": {"checks", "failures"}` (default 5 and 3), `"allow_private"` (default false), `"target"`, `"paused"` (default false, sent only when true)`}`. A target is `{"type": "http", "url", "method": "GET" | "HEAD", "accepted": ["200-299"], "body"?, "follow_redirects", "max_body_bytes"}`, `{"type": "tcp", "host", "port"}`, `{"type": "dns", "name", "expect"?}`, `{"type": "certificate", "host", "port": 443, "warn_days": 14}`, `{"type": "ping", "host"}` or `{"type": "heartbeat", "token", "period_secs", "grace_secs"}`. A body match is `{"type": "text", "text"}`, `{"type": "regex", "pattern"}` (at most 256 bytes, compiled within 256 KiB) or `{"type": "json", "path", "equals"?}`.
- **JSON path grammar** (own subset): an optional `$`, then steps `.key` or `[index]`; a key is 1 to 64 of `A-Z a-z 0-9 _ -`, an index up to 7 digits, at most 32 steps; the first key may leave out its dot. Without `equals` the value must exist and be neither `null` nor `false`.
- **Versions:** `hub.checks.put` replaces the whole set; a version lower than the hub's is refused (code 5). A check that keeps its id and kind keeps its state and history; a removed check loses both. A new heartbeat needs a token (32 to 128 of `A-Z a-z 0-9 _ -`); an existing one keeps its token when none is sent.
- **Pause:** a check with `paused: true` is kept with its state and history but is not run, a paused heartbeat is not judged (a ping still counts), and `hub.signals` leaves it out, so its rules see no value rather than a stale one; `hub.status` marks it `paused` and gives the status it had. Its time counts as no data. A heartbeat that is resumed gets a whole period and grace from the moment of the resume. The flag is additive (12.4): a hub older than it ignores the field and answers the set without it, which is how the desktop tells; there the desktop pauses the old way, with a maintenance window of the check's own labelled `senvakara:paused` (the check still runs but opens no incident). The desktop reads such a window as paused on any hub, and removes it when the check is paused by the flag or resumed.
- **CheckResult:** `{"at_ms", "outcome": {"outcome": "up"} | {"outcome": "down", "reason"} | {"outcome": "not_run", "reason"}, "response_ms"?}` as `uptime::CheckResult` serialises. **Incident:** `{"id", "check_id", "started_ms", "ended_ms"?, "cause", "failed_checks"}`. **Hour:** `{"hour_ms", "up", "down", "not_run", "response_min_ms"?, "response_max_ms"?, "response_mean_ms"?, "availability"}`.
- `hub.results.read` with `auto` reads raw results when `from_ms` is within raw retention (31 days), else hours. `hub.availability` counts with `uptime::availability` from stored results a day at a time within raw retention, else sums stored hours (the range rounded out to whole hours; an hour without a row counts as no data).
- **Issue:** `{"id", "project_id", "hash", "title", "culprit", "state", "count", "first_seen_ms", "last_seen_ms", "level", "releases", "environments"}`. **Event** is `envelope::Event` after scrubbing, with `"debug_images"` (the `sourcemap` images of `debug_meta`, at most 100) and, on a frame a source map resolved, `"original": {"source"?, "lineno", "colno", "name"?, "context_line"?, "pre_context", "post_context", "in_app"}` (line and column from 1). A frame keeps what the SDK sent; `original` is set by the hub only, and one sent by an SDK is dropped. Text read from an event loses control characters other than newline and tab before it is capped, and a field left empty counts as absent. Scrubbing also covers `transaction`, `logger`, breadcrumb categories, frame `abs_path` and `filename`, the debug images' `code_file`, and the original source lines a map adds (MON-IMPL-51).
- **Secrets in logs:** the protocol types that carry a secret or token print `<redacted>` in its place in their `Debug` output: `WriteAuth`, a heartbeat `Target` (and so `CheckSpec`, `ChecksPut`, `ChecksList` and every request holding them) and `UploadToken`; the agent's intake request head prints neither a `/hb/` token nor any header value.
- **Upload token:** `svk_upload_` and 64 hex digits, shown once; the hub keeps its SHA-256 only. It authorises source map uploads for one project and nothing else (13.6). The DSN's public key is not accepted there, because it is in every browser bundle.
- **ReleaseMaps:** `{"release"` (`""` for none), `"bundles", "maps", "bytes", "last_upload_ms"}`, newest upload first. **SourceMapRow:** `{"id", "bundle_id", "debug_id"?, "release", "dist"?, "url", "files"` (minified files tied to the map, at most 16), `"size", "uploaded_ms"}`. `maps` lists the maps of `release` when it is given (at most 500, then `truncated`), else it is empty. `total_bytes` is the maps of every project; `cap_bytes` is `sourcemaps_cap_mb`. `event_bytes` is the bytes the project's stored events take, the sum its quota (`errors_project_quota_mb`) is held to; it is additive (12.4), and a hub older than it leaves it out, so the desktop shows the project's use as unknown.
- **Issue paging and search:** `offset` skips that many matching issues, in the order of `sort` (ties by id, newest first), before the first one sent; `limit` then counts from there. `text`, trimmed, keeps the issues whose title or culprit contains it, ASCII letters compared case-insensitively (other characters exactly); it is bound as a parameter and compared with `instr`, so `%`, `_` and quotes are plain characters. A blank `text` filters nothing. A larger `offset` or longer `text` is refused (code 5). A page of 200 issues whose JSON does not fit in one frame (12.2) is halved until each part fits, in order; one issue too large for a frame on its own ends the list with `END` status failed (MON-IMPL-51). Both are additive (12.4): each CHUNK of a hub that applies them echoes `offset`; a hub older than them leaves it out and streams from the first issue unfiltered, and the desktop then skips and searches itself, at most 5,000 issues deep.
- Code 6 (NotFound) answers an unknown check, project, key, issue or event, and a `hub.sourcemaps.delete` that found no map.

### 13.3 Signals

`hub.signals` gives the values the default rules of `rules::DEFAULT_RULES` watch, one per subject:

| Signal | Subject | Value |
|---|---|---|
| `uptime.status` | check id | text `up`, `down` or `unknown` |
| `tls.days_left` | check id of a certificate check that read its certificate | number |
| `errors.events_5m` | project id | number of events received in the last five minutes |
| `errors.newest_issue` | project id | text: id of the newest issue |
| `errors.newest_regression` | project id | text `<issue id>:<count when it regressed>` |

**Who judges these rules:** the desktop only, from these signals and the events of 13.5, so an incident or issue is one alert. The hub's agent does not feed any of these signals (`rules::fed`), so a `rules.put` lists such a rule in `unsupported` and never fires it; and the desktop never pushes the rules of `web_endpoint` or `error_project` components, which do not run on a host. While no desktop runs, nothing is judged; at the next sync the events are judged at the time they happened.

### 13.4 Uptime checks

- Each check runs every `interval_secs` on a pool of `hub_check_workers` (default 4) threads fed by one scheduler through a queue of 32; a run that finds the queue full is stored as not run. A run never outlives `timeout_secs`.
- **Address rule (SSRF):** the host is resolved first (at most 16 addresses). The check is refused, without connecting, when any address is unspecified, multicast or broadcast (always), or, unless `allow_private` is set, loopback, link-local (169.254.0.0/16 with the cloud metadata address, fe80::/10), private (10/8, 172.16/12, 192.168/16), unique-local (fc00::/7), site-local, shared (100.64/10), benchmarking, documentation, discard or reserved ranges, any IPv4 address in IPv6 form (mapped, compatible, NAT64, 6to4) and Teredo, or an address of the hub itself. The connection goes to the vetted address (IPv4 first when both families resolve); nothing resolves the name a second time. Every redirect hop is vetted the same way.
- **HTTP:** redirects are judged by their status unless `follow_redirects` is set; then at most 3 hops, the same host only, never from `https` to `http`. The body is read up to `max_body_bytes` (1 KiB to 1 MiB, default 64 KiB). TLS uses rustls with the Mozilla roots (`webpki-roots`); no proxy from the environment is used.
- **Certificate:** the leaf's `notAfter` is read from its DER by a bounded walk, also when the chain is not trusted; the check is down when the certificate expired, is not trusted, or expires within `warn_days`.
- **Ping:** Linux only, through an unprivileged ICMP socket. Elsewhere, or when the hub's group is outside `net.ipv4.ping_group_range`, the result is not run with that reason.
- **Status, incidents:** every result feeds the check's `uptime::Tracker` with its status window (heartbeats: 1 of 1) and the maintenance windows that apply; the incident it opens or closes is stored and announced (13.5).

### 13.5 Events in the event log

| Kind | Body |
|---|---|
| `hub.incident.opened` | `{"check_id", "name", "incident": Incident}` |
| `hub.incident.closed` | same, with `ended_ms` |
| `hub.issue.new` | `{"project_id", "issue_id", "title", "culprit", "level", "count"}` |
| `hub.issue.regression` | same |
| `hub.issue.throttled` | `{"project_id", "notices", "until_ms"}` |

**How they reach the event log (ADR-057):** the hub stores each notice in its own `notices` table (13.7, at most the newest 10,000). Every 5 s the agent asks the hub `hub.notices.since` with its saved cursor (pages of 100, at most 20 a pull) and appends what it gets to its event log, saving the cursor in the same transaction, so a notice is appended once; the answer is `{"notices": [{"seq", "ts", "kind", "body"}], "next_cursor", "cursor_reset", "roles"}`. The hub deletes the notices up to the cursor it was asked from. The agent takes only kinds that start with `hub.` (at most 64 bytes of `a-z . _`) with a body of at most 16 KiB, so a hub cannot write an `alert.*` event. A cursor above what the hub ever issued (a new `hub.db`) is answered from the start with `cursor_reset`. Notices reach the desktop up to 5 s later than when the hub ran inside the agent.

`ts` is the time of the result or of the event's arrival, in Unix seconds as everywhere in `events.since`. **Throttle (MON-IMPL-51):** a project sends at most 10 `hub.issue.new` notices per 10 minutes (`errors::notices`); the eleventh new issue of a window appends one `hub.issue.throttled` instead (`notices` is the limit, `until_ms` the end of the window) and later ones are held back, so a flood sent with a public DSN key cannot push incidents and alerts out of the event log. The next `hub.issue.new` sent carries `"suppressed": n`, the notices held back since the one before; the field is additive (12.4). Regressions are never throttled. The issues themselves are stored as usual, and the newest stays visible through `hub.signals`. The desktop ignores `hub.issue.throttled` and `suppressed` so far. Titles, culprits and causes are plain text that came from the network: never render them as markup.

### 13.6 Intake listener

- **Paths:** `/hb/<token>` (heartbeats, `hub_uptime`), `/api/<project>/envelope/` (error envelopes, `hub_errors`) and `/api/0/organizations/<org>/chunk-upload/` and `/api/0/organizations/<org>/artifactbundle/assemble/` (source map uploads, `hub_errors`). Every other path answers 404 with no body. The reverse proxy must expose exactly these two prefixes, `/hb/` and `/api/`, and nothing else.
- **Heartbeat:** `GET`, `HEAD` or `POST /hb/<token>` (a body up to 16 KiB is read and dropped). After the rate limit and the framing, the token is looked up before any body byte is read: a known token answers `200 OK`; anything else answers 404 with no body, unread. The token's SHA-256 is compared with every stored hash in constant time. 120 pings a minute per client address, bursts of 60, unknown tokens included; past it 429 with `Retry-After`. A job on another host calls the proxy's public address after each run, for example `curl -fsS -m 10 --retry 3 https://hub.example.org/hb/<token>`.
- **Envelopes:** `envelope::check_head` runs on the head before any body byte is read; then `100 Continue` is sent when the client asked for it, the body is read (`Content-Length` or chunked) up to 512 KiB plus one byte, and `envelope::finish` decides. Its answer (status, headers, body) is written back verbatim. Limits: body 512 KiB, decoded envelope 1 MiB, event 512 KiB, 100 items, at most 16 gzip members in one body (more is 400); 60 requests a minute per address (bursts of 30) and 300 events a minute per key (bursts of 100).
- **Source map uploads (MON-IMPL-50):** the artifact-bundle flow of the bundler plugins and `sentry-cli`, as Sentry's public API documentation describes it; the contract and what was not verified are in `monitor-core::sourcemap::upload`. Point the tool's URL at the proxy, give the project's upload token as its auth token; the organization and project names are checked for shape only, the token decides the project. On the head, in this order: the route (else 404), 120 requests a minute per address with bursts of 60 (else 429 with `Retry-After`), `Authorization: Bearer <upload token>` (else 401), a `Content-Encoding` other than `identity` (415), the content type and `Content-Length` against the endpoint's cap (413); then the body, with 120 s to arrive. Refusals answer JSON `{"detail"}`.
  - `GET .../chunk-upload/` answers the options: `{"url"` (`https://<Host>` plus the path), `"chunkSize": 2097152, "chunksPerRequest": 4, "maxFileSize": 33554432, "maxRequestSize", "concurrency": 2, "hashAlgorithm": "sha1", "compression": [], "accept": ["artifact_bundles", "artifact_bundles_v2"]}`.
  - `POST .../chunk-upload/`: `multipart/form-data`, up to 4 parts named `file`, each with the SHA-1 hex of its bytes as file name and at most 2 MiB; a name that does not match its bytes is 400. A chunk already stored is kept. Chunks wait one hour for their assemble request; past 64 MiB of waiting chunks (all projects) the answer is 503 with `Retry-After: 60`. Success is 200 `{}`.
  - `POST .../artifactbundle/assemble/`: `{"checksum", "chunks", "projects", "version"?, "dist"?}`, at most 64 KiB and 256 chunks. It answers `{"state": "not_found", "missingChunks"}` until every chunk is there, then assembles at once and answers `ok` or `error` with `detail`; the hub never answers `created` or `assembling`. A repeated request for a stored bundle answers `ok`; a failed one is remembered for a day.
  - **Bundle checks:** at most 32 MiB; the zip's end record is read first and ZIP64, multi-disk archives, more than 10,000 entries and a directory outside the file are refused; only stored and deflated entries, none encrypted; entry names relative and `/`-separated, without `.` or `..` segments, `\`, `:` or control characters, at most 1,024 bytes; an entry over 64 KiB that inflates more than 200 times its compressed size, a map over 32 MiB, more than 128 MiB inflated in all, a bad CRC-32 or a map that does not parse refuses the whole bundle, and nothing of it is stored. The release comes from `version`, else from the manifest.
- **HTTP:** HTTP/1.0 and 1.1, one request per connection, every answer with `Connection: close`. Request line and each header line at most 8 KiB (414 and 431), at most 64 header lines and 32 KiB of head (431); no folded lines, no space before a colon, no bare CR, one `Content-Length`, `Transfer-Encoding: chunked` only and never with `Content-Length` (400); an `Expect` other than `100-continue` is 417. Each read or write waits at most 10 s, the head at most 10 s from the connection and a whole request at most 30 s (408 or close).
- **Connections:** `intake_workers` (default 2) workers take connections from a queue of `intake_queue` (default 16); beyond that a refuser thread answers 503 with `Retry-After: 5` (queue of 32), and past that the connection is closed unread. A client known from `X-Forwarded-For` (13.6, client address) may have one request in the workers at a time; a second one is answered 429 with `Retry-After: 1`, unread. A client that is the peer itself is not counted. Two slow heads can still hold both default workers for up to 10 s, and a slow body sent with a valid key for up to 30 s (MON-IMPL-51).
- **Client address:** the socket's peer. With `intake_trust_forwarded_for` on (default off) and a peer that is one of `intake_trusted_proxies`, the `X-Forwarded-For` entries (every such header, split on commas) are walked from the right, skipping trusted proxies, and the first other address is the client: each proxy appends the address it accepted the connection from, so entries left of the first untrusted one may have come from the client. An entry may carry a port (`203.0.113.9:443`, `[2001:db8::1]:443`) or brackets (`[2001:db8::1]`); an entry that is not an address stops the walk at the peer; when every entry is a trusted proxy, the left-most one is taken. Turn it on only when the proxies set or append that header; `monitoring.hub` turns it on whenever it publishes through a proxy.

### 13.7 `hub.db`

- In `/var/lib/senvakara-hub` (0700, the hub's user; before ADR-057 in `/var/lib/senvakara-agent`, from where `monitoring.hub` moves `hub.db-wal`, `hub.db-shm` and then `hub.db`, and refuses to run when both folders hold a `hub.db`). Own migrations (`apps/senvakara-agent/migrations/hub/`; `0004_paused.sql` adds `checks.paused`, the one home of the pause flag: the stored spec JSON is kept without it; `0005_notices.sql` adds `notices` (`seq`, `ts`, `kind`, `body`), the notices waiting for the agent, 13.5), cap `hub_store_cap_mb` (default 256), WAL with a 1 MiB journal limit, 512 KiB page cache, no memory map.
- Retention: raw results 31 days; hourly roll-ups and closed incidents 400 days; error events 90 days (an issue's first event stays). Per issue the newest 30 events plus the first; per project `errors_project_quota_mb` (default 64) of events and issue rows together (MON-IMPL-51). Over the quota the project loses, oldest first, events other than first events, then resolved and ignored issues with their events, then first events, then open issues; never the issue of the event being stored. A stored event is at most 256 KiB: breadcrumbs, extra, contexts, request, tags and long stacks are removed first and named in `trimmed`.
- Source maps (migration `0003_sourcemaps.sql`): `upload_tokens` (one SHA-256 per project), `upload_chunks` (waiting chunks), `bundles` (one per bundle checksum, `ok` or `error`), `source_maps` (one row per map with its bytes, debug ID, release and dist) and `source_map_files` (the minified file URLs tied to a map). Maps of all projects together stay under `sourcemaps_cap_mb` (default 64, 32 to 4,096): after each stored bundle the release whose newest upload is oldest goes first, maps without a release counting as one release per bundle; a bundle larger than the cap on its own is refused. Deleting a project deletes its tokens, chunks and maps.
- **Symbolication:** after scrubbing and before grouping, each frame of an accepted event is looked up by the debug ID of its file in `debug_images`, else by release, dist and file URL (as sent, without its query, then as `~/<path>`). The issue is grouped on the original frames; the stored event keeps the minified frames with `original` beside them. A missing, unknown or broken map leaves the frame as sent and never drops the event. The eight most recent parsed maps (at most 64 MiB) stay in memory; one event reads and parses at most eight maps that are not in memory, and its later frames stay as sent (MON-IMPL-51).
- Every ten minutes the hub rolls up complete hours (at most 48 per pass) and prunes. Over the cap it deletes the oldest day of raw results, then the oldest events other than first events, then the resolved and ignored issues seen least recently with their events, then the oldest day of hours, then the oldest closed incidents, then first events. Checks, open incidents, maintenance windows, projects and open issues are never pruned for the cap.
