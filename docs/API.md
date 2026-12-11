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
| `series.list` | none | `RESPONSE` `{"series": [{"name", "first_seen", "last_seen"}]}`, sorted by name |
| `series.read` | `{"name", "from", "to", "tier": "auto" \| "raw" \| "1m" \| "15m"}` (`tier` defaults to `auto`) | `CHUNK`s `{"tier", "step_secs", "points": [[ts, min, max, mean, count], ...]}`, then `END` |
| `events.since` | `{"cursor": 0, "limit": 500}` (both optional; `limit` at most 500) | `RESPONSE` `{"events": [{"seq", "ts", "kind", "body"}], "next_cursor"}` |

- Times are Unix seconds. Roles are `collector`, `hub_uptime`, `hub_errors`.
- `series.read` returns the points with `from <= ts <= to`. A raw point has `min == max == mean` and `count == 1`; a roll-up point covers `count` samples from `ts` on, so a count below the bucket's capacity shows a gap. `auto` picks the finest tier that still holds data at `from`, else the tier that reaches furthest back.
- `events.since`: ask again with `next_cursor` until `events` is empty. In this version no event kind is raised yet (rules arrive in a later task); the shape is fixed.

### 12.5 Errors

| Code | Name | Sent when |
|---|---|---|
| 1 | Protocol | a frame broke the protocol; id 0, the connection ends |
| 2 | DuplicateId | the id is already in flight |
| 3 | Busy | more than 32 requests in flight, or the agent already serves its maximum of connections (id 0, then close; `max_connections`, default 8) |
| 4 | UnknownMethod | the method is not known to this agent |
| 5 | BadParams | the payload is not JSON, or the params have the wrong shape or `from > to` |
| 6 | NotFound | no series has that name |
| 7 | Unauthorized | a write request without the right per-host secret (12.6) |
| 8 | Internal | the agent failed while answering (for example its store) |

Messages are plain text for a log or a details line, never markup.

### 12.6 Write requests and the per-host secret

Every method of version 1 is read-only. Write methods (configuration and rule updates, later tasks) carry the per-host secret set at install (`MONITORING.md` §10):

- At install the desktop draws 32 random bytes, keeps them in the OS credential store (the desktop side is a later task) and writes only `SHA-256("senvakara-agent-secret-v1\n" || secret)` as 64 hex characters into the agent's configuration (`secret_sha256`). The configuration may be read by the agent's group; it holds nothing that can be sent.
- A write request carries the secret in its params as `"auth": {"secret": "<64 hex characters>"}` (`protocol::WriteAuth`).
- The agent hashes what it received and compares the two hashes over all 32 bytes in constant time (`SecretHash::matches`); a malformed secret is refused at once (its format is public). A mismatch is `ERROR` code 7 and changes nothing.

### 12.7 Liveness

- The desktop sends `PING` (id 0, any nonce) when it has received nothing for 15 s, and drops the channel after 10 s more without any frame.
- The agent closes a connection that sent no frame for 60 s; the desktop must therefore send at least a `PING` every 60 s, also while a stream is running. The agent gives up a stream whose write has been blocked for 30 s.

## 13. Hub methods and the intake listener (MON-IMPL-42 to 48, ADR-047)

**Status:** implemented in `crates/monitor-core/src/protocol/hub.rs` (types) and `apps/senvakara-agent/src/hub/` (the hub roles). The frames, errors, write secret and liveness of section 12 apply unchanged. A hub is the same agent binary with `hub_uptime` and/or `hub_errors` in its `roles`.

### 13.1 What a hub adds to section 12.1

- With a hub role on, the agent opens **one** TCP listener, on `127.0.0.1:<intake_port>` (default `8790`), for the intake paths only (13.6), and it connects out for uptime checks. With only `collector` it still opens no TCP port and never connects out.
- Hub data lives in its own SQLite file, `hub.db`, beside the metrics store (13.7).
- Incident and issue notices are appended to the agent's event log; the desktop reads them with `events.since` like every other event (13.5).

### 13.2 Methods

Every hub method starts with `hub.`. Read methods are open to whoever may use the socket; write methods (marked **W**) carry `"auth": {"secret": ...}` as in 12.6 and are refused with code 7 before anything is done. A method of a role that is off answers code 4; on an agent with no hub role every `hub.*` method answers code 4. Times are Unix **milliseconds** in this section.

| Method | Role | Params | Answer |
|---|---|---|---|
| `hub.checks.put` **W** | uptime | `{"auth", "version", "checks": [CheckSpec]}` (at most 500) | `RESPONSE` `{"version", "checks"}` as stored, heartbeat tokens left out |
| `hub.checks.get` | uptime | none | same as `hub.checks.put` |
| `hub.status` | uptime | none | `RESPONSE` `{"checks": [{"id", "name", "kind", "status": "unknown" \| "up" \| "down", "last": CheckResult?, "open_incident": Incident?, "days_left"?}]}` |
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
| `hub.issues.list` | errors | `{"project_id", "state"?: "unresolved" \| "resolved" \| "ignored", "sort": "last_seen" \| "count", "limit"}` (`limit` 1 to 5,000, default 500) | `CHUNK`s `{"issues": [Issue]}` (200 each), then `END` |
| `hub.issues.get` | errors | `{"issue_id", "events"}` (0 to 31, default 10) | `RESPONSE` `{"issue": Issue, "events": [{"id", "event_id", "received_ms", "level", "release"?, "environment"?, "size", "first"}]}`, newest first, then the first event |
| `hub.events.get` | errors | `{"id"}` (row id from `hub.issues.get`) | `RESPONSE` `{"id", "issue_id", "project_id", "received_ms", "trimmed": [...], "event": Event}` |
| `hub.issues.set_state` **W** | errors | `{"auth", "issue_id", "action": "resolve" \| "ignore" \| "reopen"}` | `RESPONSE` the Issue |

- **CheckSpec:** `{"id"` (1 to 64 of `A-Z a-z 0-9 - _`), `"name"`, `"interval_secs"` (20 to 86,400, default 60), `"timeout_secs"` (1 to 60, below the interval, default 10), `"window": {"checks", "failures"}` (default 5 and 3), `"allow_private"` (default false), `"target"}`. A target is `{"type": "http", "url", "method": "GET" | "HEAD", "accepted": ["200-299"], "body"?, "follow_redirects", "max_body_bytes"}`, `{"type": "tcp", "host", "port"}`, `{"type": "dns", "name", "expect"?}`, `{"type": "certificate", "host", "port": 443, "warn_days": 14}`, `{"type": "ping", "host"}` or `{"type": "heartbeat", "token", "period_secs", "grace_secs"}`. A body match is `{"type": "text", "text"}`, `{"type": "regex", "pattern"}` (at most 256 bytes, compiled within 256 KiB) or `{"type": "json", "path", "equals"?}`.
- **JSON path grammar** (own subset): an optional `$`, then steps `.key` or `[index]`; a key is 1 to 64 of `A-Z a-z 0-9 _ -`, an index up to 7 digits, at most 32 steps; the first key may leave out its dot. Without `equals` the value must exist and be neither `null` nor `false`.
- **Versions:** `hub.checks.put` replaces the whole set; a version lower than the hub's is refused (code 5). A check that keeps its id and kind keeps its state and history; a removed check loses both. A new heartbeat needs a token (32 to 128 of `A-Z a-z 0-9 _ -`); an existing one keeps its token when none is sent.
- **CheckResult:** `{"at_ms", "outcome": {"outcome": "up"} | {"outcome": "down", "reason"} | {"outcome": "not_run", "reason"}, "response_ms"?}` as `uptime::CheckResult` serialises. **Incident:** `{"id", "check_id", "started_ms", "ended_ms"?, "cause", "failed_checks"}`. **Hour:** `{"hour_ms", "up", "down", "not_run", "response_min_ms"?, "response_max_ms"?, "response_mean_ms"?, "availability"}`.
- `hub.results.read` with `auto` reads raw results when `from_ms` is within raw retention (31 days), else hours. `hub.availability` counts with `uptime::availability` from stored results a day at a time within raw retention, else sums stored hours (the range rounded out to whole hours; an hour without a row counts as no data).
- **Issue:** `{"id", "project_id", "hash", "title", "culprit", "state", "count", "first_seen_ms", "last_seen_ms", "level", "releases", "environments"}`. **Event** is `envelope::Event` after scrubbing.
- Code 6 (NotFound) answers an unknown check, project, key, issue or event.

### 13.3 Signals

`hub.signals` gives the values the default rules of `rules::DEFAULT_RULES` watch, one per subject:

| Signal | Subject | Value |
|---|---|---|
| `uptime.status` | check id | text `up`, `down` or `unknown` |
| `tls.days_left` | check id of a certificate check that read its certificate | number |
| `errors.events_5m` | project id | number of events received in the last five minutes |
| `errors.newest_issue` | project id | text: id of the newest issue |
| `errors.newest_regression` | project id | text `<issue id>:<count when it regressed>` |

### 13.4 Uptime checks

- Each check runs every `interval_secs` on a pool of `hub_check_workers` (default 4) threads fed by one scheduler through a queue of 32; a run that finds the queue full is stored as not run. A run never outlives `timeout_secs`.
- **Address rule (SSRF):** the host is resolved first (at most 16 addresses). The check is refused, without connecting, when any address is unspecified, multicast or broadcast (always), or, unless `allow_private` is set, loopback, link-local (169.254.0.0/16 with the cloud metadata address, fe80::/10), private (10/8, 172.16/12, 192.168/16), unique-local (fc00::/7), site-local, shared (100.64/10), benchmarking, documentation, discard or reserved ranges, any IPv4 address in IPv6 form (mapped, compatible, NAT64, 6to4) and Teredo, or an address of the hub itself. The connection goes to the vetted address (IPv4 first when both families resolve); nothing resolves the name a second time. Every redirect hop is vetted the same way.
- **HTTP:** redirects are judged by their status unless `follow_redirects` is set; then at most 3 hops, the same host only, never from `https` to `http`. The body is read up to `max_body_bytes` (1 KiB to 1 MiB, default 64 KiB). TLS uses rustls with the Mozilla roots (`webpki-roots`); no proxy from the environment is used.
- **Certificate:** the leaf's `notAfter` is read from its DER by a bounded walk, also when the chain is not trusted; the check is down when the certificate expired, is not trusted, or expires within `warn_days`.
- **Ping:** Linux only, through an unprivileged ICMP socket. Elsewhere, or when the agent's group is outside `net.ipv4.ping_group_range`, the result is not run with that reason.
- **Status, incidents:** every result feeds the check's `uptime::Tracker` with its status window (heartbeats: 1 of 1) and the maintenance windows that apply; the incident it opens or closes is stored and announced (13.5).

### 13.5 Events in the event log

| Kind | Body |
|---|---|
| `hub.incident.opened` | `{"check_id", "name", "incident": Incident}` |
| `hub.incident.closed` | same, with `ended_ms` |
| `hub.issue.new` | `{"project_id", "issue_id", "title", "culprit", "level", "count"}` |
| `hub.issue.regression` | same |

`ts` is the time of the result or of the event's arrival, in Unix seconds as everywhere in `events.since`. Titles, culprits and causes are plain text that came from the network: never render them as markup.

### 13.6 Intake listener

- **Paths:** `/hb/<token>` (heartbeats, `hub_uptime`) and `/api/<project>/envelope/` (error envelopes, `hub_errors`). Every other path answers 404 with no body. The reverse proxy must expose exactly these two prefixes, `/hb/` and `/api/`, and nothing else.
- **Heartbeat:** `GET`, `HEAD` or `POST /hb/<token>` (a body up to 16 KiB is read and dropped). A known token answers `200 OK`; anything else answers 404 with no body. The token's SHA-256 is compared with every stored hash in constant time. 120 pings a minute per client address, bursts of 60, unknown tokens included; past it 429 with `Retry-After`. A job on another host calls the proxy's public address after each run, for example `curl -fsS -m 10 --retry 3 https://hub.example.org/hb/<token>`.
- **Envelopes:** `envelope::check_head` runs on the head before any body byte is read; then `100 Continue` is sent when the client asked for it, the body is read (`Content-Length` or chunked) up to 512 KiB plus one byte, and `envelope::finish` decides. Its answer (status, headers, body) is written back verbatim. Limits: body 512 KiB, decoded envelope 1 MiB, event 512 KiB, 100 items; 60 requests a minute per address (bursts of 30) and 300 events a minute per key (bursts of 100).
- **HTTP:** HTTP/1.0 and 1.1, one request per connection, every answer with `Connection: close`. Request line and each header line at most 8 KiB (414 and 431), at most 64 header lines and 32 KiB of head (431); no folded lines, no space before a colon, no bare CR, one `Content-Length`, `Transfer-Encoding: chunked` only and never with `Content-Length` (400); an `Expect` other than `100-continue` is 417. Each read or write waits at most 10 s and a whole request at most 30 s (408 or close).
- **Connections:** `intake_workers` (default 2) workers take connections from a queue of `intake_queue` (default 16); beyond that a refuser thread answers 503 with `Retry-After: 5` (queue of 32), and past that the connection is closed unread.
- **Client address:** the socket's peer. With `intake_trust_forwarded_for` on (default off) and a loopback peer, the right-most `X-Forwarded-For` entry instead: the proxy appends the address it accepted the connection from, every entry left of it came from the client. Turn it on only when the proxy sets or appends that header.

### 13.7 `hub.db`

- Own migrations (`apps/senvakara-agent/migrations/hub/`), cap `hub_store_cap_mb` (default 256), WAL with a 1 MiB journal limit, 512 KiB page cache, no memory map.
- Retention: raw results 31 days; hourly roll-ups and closed incidents 400 days; error events 90 days (an issue's first event stays). Per issue the newest 30 events plus the first; per project `errors_project_quota_mb` (default 64) of events. A stored event is at most 256 KiB: breadcrumbs, extra, contexts, request, tags and long stacks are removed first and named in `trimmed`.
- Every ten minutes the hub rolls up complete hours (at most 48 per pass) and prunes. Over the cap it deletes the oldest day of raw results, then the oldest events other than first events, then the oldest day of hours, then the oldest closed incidents, then first events. Checks, open incidents, maintenance windows, projects and issue rows are never pruned.
