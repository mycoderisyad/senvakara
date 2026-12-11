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

- The agent listens on a Unix socket only: `/run/senvakara/agent.sock` by default (`socket_path` in its configuration), mode `0660`, in a directory the systemd unit creates with mode `0750`. Root and the members of the socket's group may connect; the kernel enforces it. No TCP port is opened and the agent never connects out.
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
- `CANCEL` stops a stream: the agent answers `END` status 1 at its next page (500 rows). A `CANCEL` for an id that has ended is ignored.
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

- The desktop sends `PING` (id 0, any nonce) when it has received nothing for 15 s, and drops the channel after 10 s more without any frame.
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
- The agent evaluates a rule only when it observes its signal; the others are kept, listed in `unsupported` and in `rules.get` with `supported: false`, for the desktop or the hub. Observed now: every series signal of 12.8 (by its signal part, value in the signal's unit, so `cpu.percent` 12.5, subject the series' subject), `host.memory_pressure_percent` (`some avg60` of `/proc/pressure/memory`, subject `host`) and `host.disk_used_percent` (used / total of each block-device filesystem, subject `disk:<device>`). With the log followers (12.10) also `security.ssh_failed_logins_5m` (subject `host`) and `access.server_error_percent` (subject `source:<id>`). Of the default rules this covers `disk_nearly_full`, `memory_pressure`, `ssh_login_burst` and `server_errors`; `new_listening_port` and `account_or_key_change` need listener and account snapshots the agent does not take yet; `service_down`, `restart_loop` and the rules of the hub and the desktop are not evaluated here.
- After every sample tick each supported rule runs the state machine of `monitor_core::rules::evaluate` for each covered subject; an observation is given once, so ticks without a new one count as silence (No data). Each transition is an event, written in the same transaction as the state after it: kind `alert.started_firing`, `alert.resolved`, `alert.repeat_due`, `alert.no_data_started` or `alert.no_data_ended`, `ts` the transition's time in seconds, body the `Transition` (`{"rule", "subject", "kind", "at_ms", "severity", "value", "notify"}`). The desktop notifies for `notify: true` only.
- `rules.get` gives every state as `monitor_core::rules::RuleState` (at most 2,000). States are saved when their phase, mute, rule version or the baseline of a `changed` rule moves, and otherwise every five minutes, so after a restart the agent continues a hold or an alert where it stopped.
- `alerts.ack` acknowledges the open alert of the rule for the subject, or for every subject; `changed` counts the alerts acknowledged. Reminders stop until it resolves. `alerts.mute` with a subject mutes that subject (starting a state if it had none); without one it sets the rule's `muted_until_ms`, which the next `rules.put` replaces. A muted rule keeps moving and records every transition with `notify: false`. An unknown rule id is code 6.

### 12.10 Log sources, positions and search (MON-IMPL-36)

- `sources.put` replaces the whole source list of the host; `version` works as in `rules.put`. A source is `{"id", "app", "component", "target"}`: `id` 1 to 64 of `a-z`, `0-9`, `-`, `_`, unique; `app` and `component` label its lines; `target` is one of `{"kind": "journald", "unit"}` or `{"kind": "journald", "identifiers": [1 to 8 syslog identifiers]}`, `{"kind": "container", "name"}` (its entries in the journal, the `journald` log driver) and `{"kind": "file", "path", "access"}` (an absolute path without empty, `.` or `..` parts, not under `/proc`, `/sys` or `/dev`; `access: true` reads it as an nginx or Caddy access log too). Names are checked with `monitor_core::logquery`'s validators and reach `journalctl` only as single arguments, never through a shell. At most 32 sources. A source whose target is unchanged keeps its position; a removed or changed one loses it.
- Each source is followed by its own thread. A journal source runs `journalctl --follow --output=json` from the saved cursor (`--after-cursor`), or from now on the first start. A file source is read by device, inode and offset every second: a rotation (the path names another inode) reads the old file to its end, final line without a newline included, then the new one from its start; a truncation (smaller, or the bytes before the offset changed) starts again at 0; after a restart a saved inode found at `<path>.1` is read to its end first. No line is counted twice and, short of a rotated file removed before the agent read it, none is skipped.
- Every five seconds the agent writes, in one transaction, each source's position after its last counted line and the counts of the lines before it (12.8): after a crash or a restart it reads again exactly the lines whose counts were not written.
- `sources.get` gives each source's `state`: `starting`, `following`, `missing` (the file does not exist yet), `needs_root` (the agent's user may not read it), `needs_docker_gate` (no journal entry of the container yet: it logs through another driver), `failed`; `detail` is one plain sentence; `lines` counts lines read since the agent started; `saved_at` is when the position was last written. A built-in follower of the `sshd`, `sshd-session` and `sudo` journal entries comes last under the id `builtin:security`; it reads five minutes back at every start and saves no position.
- `logs.search` reads each named source (all configured ones when `sources` is empty) for `from <= time < to` and sends the lines that match `query` (the `logquery` filter language) as `CHUNK`s of at most 200 lines, one source after the other, then `END`. A journal source reads the newest 100,000 entries of the range, a file source its last 16 MiB (the current file only, not rotated ones), each for at most 30 s; `truncated: true` on a source's last chunk says it was not read to its end. `max_lines` caps the lines of the whole search. `CANCEL` stops it with `END` status 1. Nothing is indexed or stored: lines leave the host only in these answers.
- `logs.recent` gives a source's last 32 lines and up to four excerpts of ten lines before and after its latest errors, messages cut at 512 bytes; they live in memory only and start empty at every start.
- The log methods need the `collector` role; without it they are code 4.
