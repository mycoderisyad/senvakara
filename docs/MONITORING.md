# App Monitoring — Plan (Phase 13)

**Status:** plan, written 2026-12-11 from the owner's decisions of that day. Nothing in this file is built. Phase 0 (the seven spikes) ran on 2026-12-11: its results are in §12 and in the records under `tools/spikes/MON-SPIKE-*.md`, and the text below says where a value was measured. Whatever is not marked as measured is still a starting value or a candidate. Tasks are in `TASKS.md` (Phase 13), decisions in `DECISIONS.md` (ADR-042 to ADR-048), requirements in `PRD.md` §6.5 (MON-02 to MON-14).

## 1. Goal

A developer who runs several apps, deployed in different ways (VPS with and without Docker, Vercel, Cloudflare, Supabase), sees all of them in one place in Senvakara: which app has a problem, how heavy each one is, and for one app its metrics, logs, errors, access, security events and deploys. One click moves from app to app, and an alert leads straight to its cause.

What the owner decided (2026-12-11):

| Decision | Consequence |
|---|---|
| Monitoring is organised **per app**, with a fleet overview | A new entity, App, above hosts (ADR-043) |
| **Native, written from scratch in Rust.** Checkmate, Capture, GlitchTip, Loki and Grafana are references for features only | No code is copied or ported from them (ADR-042, §11) |
| **One-click install** on mixed hosts (Docker and non-Docker) | Own static agent, installed through Workflows (ADR-044, §8) |
| Alerts are **desktop notifications**; no Telegram or other chat channel | Tray, background polling, catch-up on launch (ADR-045, §6) |
| The app **may stay in the tray and poll** | Amends ADR-034 and AGENTS rule 8, opt-in and bounded |
| Both tiers: agentless over SSH, and always-on agent and hub | Three data sources behind one model (§4) |
| Open source: users bring their own provider tokens | No shipped client secret; tokens stay on the PC (ADR-046) |
| Account auth and cross-device sync are **not** in this plan | Local-first stays: no account, cloud service or relay is required (`PRODUCT.md`) |

## 2. What exists today

Checked in the repository on 2026-12-11.

| Piece | Where | Use for this plan |
|---|---|---|
| Host metrics over SSH, no agent, pulled only while the UI asks | `crates/metrics/src/lib.rs`, `crates/app/src/monitor.rs` (MON-IMPL-01/02) | Starting point of the agentless source; its parsers move into the shared crate |
| Stream-local and `direct-tcpip` channels over SSH | `crates/adapters-ssh/src/lib.rs` (`channel_open_direct_streamlocal`, `channel_open_direct_tcpip`) | Reaching the agent's Unix socket with no open port |
| Health probes as Workflow modules | `crates/workflow/modules/monitoring/` (`certificate`, `container`, `disk`, `http`, `memory`, `systemd_unit`, `tcp_port`) | Stay as they are; a probe node can be added to an App as a component |
| Watch mode, on screen only | ADR-034 | Stays for Workflows; continuous monitoring moves to the Monitoring section |
| Host facts (system, package manager, init, Docker, Compose) | ADR-035, `crates/app/src/facts.rs` | Deciding what an agent can read on a host and which modules may run |
| Security posture check, read-only | `crates/app/src/posture.rs` | Feeds the Security tab |
| One HTTPS client, GitHub sign-in by device flow, tokens in Credential Manager | ADR-032, `crates/adapters-github/` | Pattern for provider connections |
| Module contract: `check`, `apply`, `health`, `remove`, sudo per run | `crates/workflow/modules/README.md` | The agent and hub install as two new modules |
| In-process SSH and SFTP host for tests | `crates/app/src/wfrun/tests/fake_host` | Tests of the agentless source and the agent client |

Not there yet: an App entity, any history of metrics, log search, error tracking, alert rules, a tray icon, notifications, any provider other than GitHub, any process of ours on a remote host.

## 3. What the user sees

A **Monitoring** section in the navigation, beside Workflows.

**App list (left).** Every app with a status mark and the count of open alerts. One click opens the app; clicking the count opens its alerts.

**All apps (overview).** One sortable table: status, open alerts, CPU, memory, requests per minute, error rate, slowest response, unresolved errors, last deploy. Sorting by a column answers "which app is the heaviest". A second view lists hosts, because several apps can share one machine.

**One app.** Tabs, each hidden when the app has no source for it:

| Tab | Shows |
|---|---|
| Overview | Status of every component, uptime, key numbers, open alerts, last deploy, recent errors |
| Metrics | Time-series charts per component (CPU, memory, disk and network I/O, restarts, pressure), with a shared time range and auto refresh |
| Logs | Search and live tail over every log source of the app, with a count-over-time bar and filters by source, level and text |
| Errors | Issues grouped from application errors: first and last seen, count, releases and environments affected, stack trace, breadcrumbs, request |
| Access | Requests, status classes, slowest and most requested paths, top clients, from web server logs and provider analytics |
| Security | Failed and accepted SSH logins, sudo use, bans, new listening ports, changes to accounts and authorised keys, certificate expiry, vulnerable dependencies, posture |
| Deploys | Deploy and CI history across GitHub Actions, Vercel and Cloudflare, with the commit |
| Alerts | Rules of this app, their state, and the history of what fired |

**Everywhere.** A time-range control (relative and absolute, drag on a chart to zoom), an alert inbox reachable from any section, and a tray icon whose mark and menu reflect the worst open alert.

Dashboards are fixed and designed per component kind. A dashboard builder with free panels is not in this plan (§13).

## 4. Model and data sources

### 4.1 App and components (ADR-043)

An **App** is a named group of **components**. A component is one monitored thing and has a kind:

| Kind | Example | Signals |
|---|---|---|
| Service on a host | Docker container, Compose project, systemd unit, bare process | resource use, state, restarts, logs |
| Web endpoint | `https://app.example.com/health` | uptime, response time, certificate |
| Web server site | an nginx or Caddy site | access analytics |
| Deployment on a provider | Vercel project, Cloudflare Worker or Pages project | deploy state, provider analytics and logs where the plan allows |
| Managed database | Supabase project | health, logs, usage |
| Repository | GitHub repository | CI runs, security alerts |
| Error project | a DSN on the hub | issues and events |

A host can carry components of several apps. Components are proposed by a scan and confirmed by the user; nothing is merged or assigned by name alone, in the spirit of AGENTS rule 7.

### 4.2 Three sources, one model

| Source | Runs | Gives | Needs |
|---|---|---|---|
| **Agentless** | In the desktop, over the host's SSH connection | Live values, live tail, search at the source, a security snapshot. No history while the desktop is not connected | Nothing installed |
| **Agent** | On each monitored host, always on | History, rules evaluated on the host, events while the desktop is away | One-click install |
| **Hub** | The agent on one host, with two more roles | Uptime checks from outside, error tracking | One-click install, one public HTTPS address for error intake |
| **Provider** | In the desktop, over HTTPS | Deploys, analytics, logs and security alerts of hosted platforms | A token the user pastes |

The UI and the alert engine read one model; a tab does not know which source filled it. A component reports which source it has, so the UI can say "history needs the agent" instead of showing an empty chart.

### 4.3 Kinds of services on a host

| How the app runs | Resource use per app | Logs | Precision |
|---|---|---|---|
| Docker container or Compose project | The container's cgroup (`cpu.stat`, `memory.current`, `io.stat`, `pids.current`) | Container logs | Exact |
| systemd unit | The unit's cgroup | journald | Exact |
| Bare process (pm2, nohup, screen) | The process tree found from its listening port or command line | A file the user names | Approximate, and said so in the UI |

Cgroup v2 only at first. A host on cgroup v1 shows host metrics and reports per-app resource use as not supported there.

## 5. Architecture

```
apps/senvakara            Monitoring UI: controllers in src/monitoring/, screens in ui/screens/monitoring/
crates/app                monitoring service: sources, scheduler, alert inbox, notifier (headless)
crates/monitor-core       pure: model, parsers, log query, rule state machine, error grouping, envelope parser
crates/adapters-providers HTTPS to provider APIs, one module per provider, fixed host allow-list
crates/storage            new tables for apps, components, connections, rules, cursors, cached events
apps/senvakara-agent      the agent binary (Linux, static), built on monitor-core
crates/workflow/modules   monitoring.agent and monitoring.hub install modules
```

MON-SPIKE-01 settled the build layout: the agent is `apps/senvakara-agent`, a member of the root workspace with its Linux-only code behind `cfg`, built for both targets with `cargo-zigbuild` and a pinned Zig, in CI and on a Windows PC alike (no Docker or WSL). MON-IMPL-10 absorbed `crates/metrics` into `crates/monitor-core` (ADR-049).

`crates/monitor-core` has no I/O, like `crates/workflow`. A parser takes text or bytes and returns typed values, so the agent (reading a file) and the agentless source (reading the same file through `cat` over SSH) share it, and both are tested from fixtures without a host.

### 5.1 The agent

One static binary for `x86_64` and `aarch64` Linux (musl). Measured in MON-SPIKE-01: a hello binary with bundled SQLite is about 2.1 MB per target, of which SQLite is 1.2 to 1.75 MB, and it ran in containers of Debian 12 and 13, Ubuntu 22.04 and 24.04, Fedora 45 and Rocky Linux 9 on both architectures. Roles are switched on in its configuration, which the desktop writes.

- **Autonomous per host.** It collects, stores, evaluates the rules of its host and records alert events locally. It never talks to another agent and opens no connection to the desktop. There is no agent-to-hub network, so no inter-host trust and no extra open port.
- **Unprivileged.** A dedicated system user with no shell, in `systemd-journal` on every distribution and in `adm` on Debian and Ubuntu (where that group owns `auth.log`, the nginx logs and `fail2ban.log`); never in `wheel`. The unit carries the sandboxing directives listed in MON-SPIKE-03 (`systemd-analyze security` 1.3 with every source still readable); `ProcSubset=pid`, `PrivateNetwork=yes` and `ProtectProc=invisible` are left out because each removes a source. As built (ADR-057, not yet run on a host): the collector uses no IP socket, so its unit allows `AF_UNIX` only and no IP address; the hub roles run in a service of their own (§5.2).
- **Docker without the `docker` group**, which Docker's own documentation calls root-level (MON-SPIKE-03). Resource use per container comes from cgroups and needs no grant. Names, state, logs, stats and events come through a read-only gate of ours: a socket unit, and a separate helper that alone holds the `docker` group and forwards a fixed list of `GET` endpoints (list, logs, stats, events), never inspect, which holds the container's environment. With the gate off, containers show as ids with resource use only. Joining the `docker` group is an explicit opt-in with the warning. No source of container names was readable without root on the three test hosts. As built (2026-12-12, not yet run on a host): the gate is `senvakara-agent docker-gate` behind a socket unit with `MaxConnections=48`; the gate's socket is open only to the `senvakara-agent` user (0600), not to its group; container log sources follow through it with `since` and re-attach and fall back to the journal, and the agent answers `containers.list` (list, restarts, health) from it. Container state does not feed rules yet.
- **Reported as "needs root", never silently missing:** `fail2ban-client` (its log file is read instead), the process behind another user's listening port (port and owning uid are read), other users' `authorized_keys` (account changes and key use from the journal remain), certificate files under `/etc/letsencrypt` (expiry is read from a TLS handshake, ADR-055; built, not yet run against a real host), and on Fedora `/var/log/secure`, `audit.log` and the web server log directories.
- **Reached over SSH only.** It listens on a Unix socket (`/run/senvakara/agent.sock`, mode 0660, the agent's group); the desktop opens it through the host's existing SSH connection (`direct-streamlocal`), one channel per host. Observed in MON-SPIKE-02 on stock sshd of Ubuntu 24.04 (OpenSSH 9.6) and Fedora 45 (OpenSSH 10.5), as root and as another user, and after `security.ssh_hardening` with its defaults; no Debian host was available. A round trip costs the network's round-trip time (median 4 to 37 ms on the test hosts).
- **Fallback.** When sshd refuses the channel, the same frames go through one long-lived SSH exec of `senvakara-agent query`. On OpenSSH 9.6 the channel is refused not only by `AllowStreamLocalForwarding no` but also by `AllowTcpForwarding no` and by a `PermitOpen` other than `any`; the fallback worked in each of these cases. A forced command (`ForceCommand`, `command=` in `authorized_keys`) leaves no transport, and the UI says so. Every refusal looks the same to the SSH client, so the desktop finds the cause through the exec: it works (sshd forbids forwarding), permission denied (the SSH user is not in the agent's group), or no such file (no agent).
- **Versioned protocol.** Frames with a `u32` little-endian length (at most 1 MiB), a kind and a request id, so several requests share one channel. The first exchange is HELLO, with a magic that tells an agent from a forced command's output and the range of versions the sender accepts, answered by WELCOME or MISMATCH; a mismatch offers an update of the older side instead of failing a request. A streamed answer is CHUNK frames closed by END; CANCEL and PING/PONG exist; payloads are JSON. Written down in MON-SPIKE-02; `API.md` gets the contract in phase 5.
- **Local store.** SQLite (`rusqlite`, bundled, already used by `crates/storage`). Metrics in tiers that are rolled up and pruned; events and alert states; positions of every log source. Tiers: 15 s samples for 48 h, 1 min for 14 days, 15 min for 180 days, kept after MON-SPIKE-07 measured them over 180 simulated days: 62 MB for a host of 175 series and 139 MB for one of 395 series (20 containers), about 360 KB per series for the three tiers. That is with one row per timestamp holding packed values and 16 KB pages, which was 2 to 4 times smaller than a row per sample. Default disk cap: 256 MB, changeable; what is dropped first when the cap is reached is not tested yet. Series need name normalisation and garbage collection: units such as `session-N.scope` made 54 series in 40 minutes.
- **Logs stay where they are.** The agent does not copy logs into its own store. It follows each source from a saved position, derives counters from it (errors per source, access statistics, security events) and answers searches by reading the source for the asked time range. A bounded buffer keeps the lines around an error for sources that rotate fast.
- **Resource budget.** Targets for the gate of phase 5, measured on a 1 vCPU / 1 GB host: resident memory under 40 MB, CPU under 1 % of one core on average. These stay starting values. MON-SPIKE-07 measured only a prototype collector without socket, rules or hub, for 1.08 h on such a host: 2.5 MB resident for the collector, 11 MB for its `journalctl` child, 0.015 % of one core for both. The day-long run was moved by the owner (2026-12-11) to when the agent is complete, at the gate of phase 5.

What it reads, from the kernel, systemd and Docker documentation (§15):

| Signal | Source |
|---|---|
| Host CPU, memory, load, disk and network counters, pressure | `/proc/stat`, `/proc/meminfo`, `/proc/loadavg`, `/proc/diskstats`, `/proc/net/dev`, `/proc/pressure/*`, filesystem statistics |
| Per container and per unit | cgroup v2 files, readable by any user. Confirmed on the three test hosts (all systemd driver): units at `system.slice/<unit>.service`, containers at `system.slice/docker-<id>.scope`; `docker/<id>` (cgroupfs driver) is from the documentation only. Cgroups carry no network counters |
| Unit state and restarts | systemd |
| journald | `journalctl --output=json` resumed with a saved cursor, so no linking against libsystemd. The child process is about 80 % of the prototype's memory. SSH entries are matched by identifier, not unit: `sshd` on Ubuntu 24.04, `sshd-session` on Fedora 45; sudo is `sudo` on both |
| Files | offset and inode per file, rotation followed |
| Access | nginx and Caddy access logs; response times only when the log format records them, which the setup offers to switch on |
| Security | sshd and sudo entries, fail2ban, listening sockets, account and authorised-key changes (compared by hash), pending security updates, certificate expiry |

### 5.2 The hub

The hub adds two roles to a host that runs the agent, in a service and user of its own (ADR-057), on a host of the user's choice, preferably not one that runs production apps: a monitor that dies with what it watches reports nothing.

**Uptime checks.** HTTP and HTTPS (GET or HEAD, accepted status codes, body match by text, regex or JSON path), TCP port, DNS, certificate expiry with a warning ahead of time, ping where the host allows it without root, and heartbeats (a URL a cron job or backup calls; silence raises the alert). A status window (so many failures out of the last checks) decides up and down, so one lost packet opens no incident. Incidents open and close by themselves; maintenance windows mute them. Checks run from one place, the hub, and the UI says so.

**Error tracking.** See §7.

The hub listens on loopback. Uptime results and issues reach the desktop through the same SSH path as every agent. The one exception is error intake, which applications on Vercel, phones and browsers must reach: it is published through a reverse proxy with TLS that the setup configures (the existing nginx module, or the existing `networking.cloudflared` module), and it accepts intake requests only.

As built (2026-12-12, ADR-052 and ADR-057, not yet run on a host): `monitoring.hub` writes the hub's settings to `/etc/senvakara/hub.json`, leaving `agent.json` alone, and runs the hub as `senvakara-hub.service` under the user `senvakara-hub`, apart from the collector: it cannot read host logs, the journal, the agent's data or Docker, and its unit, not the agent's, gets `IPAddressAllow=any` for uptime checks. Its socket `/run/senvakara-hub/hub.sock` admits only the agent's user; the agent passes the desktop's `hub.*` requests on and pulls the hub's incident and issue notices into its event log every 5 s, so the desktop's path is unchanged (API.md §13.1). Intake binds to loopback and is published through Caddy, nginx or a Cloudflare Tunnel, which forward only `/hb/` and `/api/` with capped bodies; data is in `/var/lib/senvakara-hub/hub.db` and is kept on remove. An install from before ADR-057 is moved by running `monitoring.agent` and `monitoring.hub` again: the proxy sites go down first, the hub leaves the agent, `hub.db` moves to the hub's folder, and a site comes back only once the hub holds the intake port.

### 5.3 The desktop

- A **scheduler** in `crates/app` owns every monitoring timer, with one budget: which hosts it may poll, how often, and how many at once. No controller starts its own timer.
- **Cursors.** For each agent the desktop keeps the last event it has seen, so "what happened since" is one request.
- **Cache.** Recent values, issues and events are cached in the desktop's SQLite so the section opens at once and reads offline. The agents stay the source of truth.
- **Charts** are an own Slint component (the software renderer has no chart). Decided in MON-SPIKE-05: Rust draws the plot area into an image, with the minimum and maximum of each physical pixel column, so one-sample spikes and gaps stay visible and the number of points does not matter; Slint draws the frame, labels, legend, hover read-out and drag band. Measured headless: one chart of 8 series over 48 h pans in about 1 ms a frame, a hover costs about 1 ms, idle draws nothing; a Slint `Path` took 389 ms for the same chart. Limits: 8 series per chart, 8 charts of 900x260 at scale 1.0 or 6 at 1.5. A pan that leaves the drawn range redrew every chart on the UI thread in 57 to 300 ms, so full redraws go to a worker thread; that combined variant is not built and is the first measurement of MON-IMPL-16. A real window and real mouse input were not tested. `TESTING.md` has no frame-rate gate yet; the spike proposes one.

## 6. Alerts, tray and notifications (ADR-045, ADR-048)

**Rule.** A signal, a condition, a duration the condition must hold, a severity and a scope (an app, a component, or every component of a kind). States: OK, Pending, Firing, No data. A rule notifies when it starts firing and when it resolves, and again after a repeat interval while it stays firing.

**Where a rule is evaluated.** Host signals on that host's agent; uptime and error signals on the hub; provider signals in the desktop. Without an agent, host rules are evaluated in the desktop while it is connected. Rules are written in the desktop and pushed to the agents with a version. As built, live values stay agentless and a host's agent takes the rules it can judge, which the desktop then skips (ADR-053).

**Default rules.** Adding a component adds its rules, already tuned, so the first install is useful without configuration: disk nearly full, memory pressure, service down, container restart loop, endpoint down, certificate expiring, error spike, new issue, regression, failed deploy, failed CI run, burst of failed SSH logins, new listening port, account or key change, critical dependency alert. Each can be edited, muted or removed. As built there are 17: these 15 plus "server errors" (share of 5xx answers of a site) and "database unhealthy" (a managed database), and rule signals use the model's names, such as `disk.used_percent` and `pressure.memory` (ADR-054).

**Inbox.** One list for every app, grouped by app and rule so a flapping host makes one entry. An alert can be acknowledged, muted for a time, or opened at its cause (the chart at that moment, the log lines, the issue).

**Tray and background.**
- Slint 1.19.0 has a `SystemTrayIcon` element (Windows notification area, `StatusNotifierItem` on Linux, the macOS menu bar). On Linux a desktop without `StatusNotifierItem` support shows no icon; the app then behaves as if the tray were off.
- "Keep running in the tray" is a setting, off until the user turns it on in the monitoring setup. With it on, closing the window hides it; the tray menu has Open and Quit.
- Background polling is per app and has a stated interval. In the background the desktop connects only to hosts whose credentials need no prompt, never asks for a password, never accepts a new host key, and backs off from a host that fails.
- A desktop notification names the app and the alert; clicking it opens the app at the alert where the platform supports that. Decided in MON-SPIKE-04 for Windows: toasts through the `windows` crate the app already uses, each carrying the app and alert as its argument, with a COM activator so a click after the app has exited starts it at that alert; the application identity is `dev.senvakara.desktop`, registered per user by the app. `notify-rust` is not used: it puts no argument on a toast and has no activator. Observed without clicks: the tray icon and its changes, close to tray on a separate desktop, a second launch reaching the first, toasts arriving, activation after exit when triggered directly. The clicks themselves wait for the owner's manual run. The app must release its toast objects and revoke its COM registration before exit, or the process does not end.
- **Catch-up.** On launch and on reconnect the desktop asks every agent for events since its cursor and shows one summary ("while you were away"), not one notification per event.

A closed laptop receives nothing; the next launch shows what happened. A channel that reaches a phone is out of this plan by the owner's decision.

## 7. Error tracking (ADR-047)

The hub accepts events from the official, unmodified Sentry SDKs. The wire format is published, the SDKs for JavaScript, PHP, Laravel, Go and Java/Android are MIT, and a project's DSN is all an application needs. We write the receiver; we ship no SDK.

**Intake**, from the SDK development documentation (§15):

- One endpoint: `POST /api/{project_id}/envelope/`, with or without the trailing slash. The legacy `/store/` endpoint is not added: no SDK in MON-SPIKE-06 used it.
- Authentication by the project's public key: the `X-Sentry-Auth` header (PHP, Go, Java), the `sentry_key` query parameter (the only form the JavaScript SDKs send), or the `dsn` in the envelope header (Go and PHP send it beside the header); any one is enough and forms that disagree are refused.
- Envelope: a header line, then items, each a header line and a payload, with a declared length (Go, Java) or without (JavaScript, PHP). Unknown item types are skipped. Event bodies differ: Go sends `exception` as a bare array, PHP leaves `event_id` to the envelope header, timestamps are float seconds or RFC 3339 with an offset.
- Any content type or none: seen were `application/x-sentry-envelope`, `text/plain;charset=UTF-8` (browser) and no header at all (Node, which also sends chunked bodies without `Content-Length`). CORS answers that expose `X-Sentry-Rate-Limits` and `Retry-After`; the browser made no preflight in the spike, other setups can.
- Request bodies plain, gzip and deflate. Only PHP and Java compressed, both with gzip; no SDK sent brotli or zstd, so those are not needed at first.
- Answers: 200 with the event id; 400, 403, 413 and 429 with `Retry-After` and `X-Sentry-Rate-Limits`. Go, Node, PHP and Java were seen to stop after a 429 and resume after the stated time; the browser and the reactions to 400, 403 and 413 were not tested.
- Limits of our own, below Sentry's: a cap per item and per envelope after decompression, a rate per key and per address, all refused before parsing. The largest envelope seen was 59 KB (a Laravel event with a 61-frame trace). A gzip body of more than 16 members is refused (found by the hostile-input tests).
- Not run: the Android SDK itself (the emulator never booted; its Java core was run on the JVM and behaved like the other server SDKs). Sessions, device context and cached crashes of Android are unobserved.

**Kept:** `event` items (errors and messages). **Accepted and dropped at first:** sessions, client reports, transactions, spans, profiles, replays, logs, metrics, attachments, check-ins (seen in the spike: `session`, `sessions`, `span`, `client_report`). Candidates for later, each its own decision: check-ins as heartbeats, transactions as response times.

**Grouping** follows the documented order: a fingerprint the application set (with `{{ default }}` standing for ours), else the application's own frames of the stack trace (module, file, function, context line), else the exception type and value, else the message. Sentry's server-side grouping rules are not reproduced.

**Issue life.** Unresolved, resolved, ignored; a resolved issue that happens again reopens as a regression and alerts. Per issue: first and last seen, count, releases and environments, the events with stack trace, breadcrumbs, request, tags and context.

**Private data.** Client addresses, cookies, authorisation headers and fields that look like secrets are removed at intake by default, before anything is stored. Text from events is drawn as plain text in the desktop and never as markup.

**Source maps.** Minified JavaScript traces are unreadable and group badly without them. The plan stores raw frames from the start and adds symbolication in its own task of phase 7: debug IDs, and the upload contract the bundler plugins already speak (chunk upload and assemble), so users keep their build setup. `sentry-cli` is under the Functional Source License and is never bundled. As built (2026-12-12, hub half, not run against a real bundler): the user installs the bundler plugin, points its URL at the hub's published address (the proxy already exposes `/api/`) and sets the project's upload token as the auth token; the token is a secret of its own, not the DSN key (ADR-050, owner to confirm); limits and the store are in ADR-051.

**Setup.** Adding an error project creates the DSN and shows the snippet for the app's framework. Adding the SDK to the application's code is the one step that stays with the developer.

## 8. One-click install

A **Set up monitoring** flow: pick the hosts, pick which one is the hub (or none), confirm. Behind it is an ordinary workflow the user can open and read, built from two new modules:

| Module | Does |
|---|---|
| `monitoring.agent` | Verifies and installs the binary, creates the user and the unit, writes the configuration, starts it. `health.sh` reports its state; `remove.sh` uninstalls and, as the module contract requires, leaves the data and prints where |
| `monitoring.hub` | Switches on the hub roles (uptime checks, error intake) and publishes error intake through the chosen proxy (Caddy, nginx, or instructions for a Cloudflare Tunnel); needs `monitoring.agent` |

- The binaries for both architectures ship with the desktop release, like `scrcpy-server` and `senvakara-rdp.exe`, with their SHA-256 compiled into the app. The host verifies the hash before it installs. Nothing is downloaded on the host.
- Root is needed once per host, asked per run as for every workflow (no stored sudo password).
- systemd hosts on the systems Workflows already supports (Debian 12/13, Ubuntu 22.04/24.04, Fedora and the RHEL family). Any other host stays agentless and says why.
- An update is the module's version rising: the node shows "update available" and one click runs it. The desktop keeps speaking to the older protocol version until then.
- After the install the desktop scans each host and proposes components: containers and Compose projects, running units that are not part of the base system, listening ports, web server sites.

## 9. Provider connections (ADR-046)

Tokens are pasted by the user, stored in Credential Manager, used only from the PC and sent only to that provider's API host. No provider token is ever written to a host, an agent or a workflow. The app ships no client secret.

GitHub keeps the device-flow sign-in it has (ADR-032); it is the only one of the four with a documented sign-in that needs no client secret. For the other three the user pastes a token, and the Connections screen says which permissions to tick and checks the token before it is saved.

### 9.1 What each provider offers

From the providers' documentation, read on 2026-12-11 (§15). Plans and limits change; phase 3 re-reads them, and the UI states a limit where it shows the data ("last hour only on this plan").

| Provider | Token | Data the plan uses | Limits to design for |
|---|---|---|---|
| **Vercel** (`api.vercel.com`) | Created in account settings, scoped to an account, a team or one project, with an expiry. Scope limits which resources, not read versus write: there is no read-only token | Projects, deployments and their state, build logs (deployment events), runtime logs as a stream (level, message, path, status, time), project domains | Runtime logs are kept 1 hour on Hobby, 1 day on Pro. No REST endpoint for request, error or latency numbers was found; only page views from Web Analytics. Complete request logs need Drains (paid plans). Rate limits are per endpoint and returned in headers |
| **Cloudflare** (`api.cloudflare.com/client/v4`) | API token with a policy per account or zone; read-only by ticking only Read permissions | Workers scripts and Pages deployments; Workers requests, errors and CPU-time quantiles and zone HTTP analytics through the GraphQL Analytics API; firewall events; Workers Logs through the observability query endpoint | The Workers analytics dataset is marked beta. Grouped firewall events need Pro at zone level. Workers Logs on the free plan: 0.5 GB per day, kept 7 days. 1,200 API requests and 300 GraphQL queries per 5 minutes. No documented live-tail API (the CLI only) |
| **Supabase** (`api.supabase.com`) | Personal access token; a scoped token limits organisations, projects and permissions (Logs read, analytics usage read) | Projects and their status, health per service (auth, database, pooler, realtime, REST, storage), logs by SQL over a window of at most 24 hours, request counts per service, a Prometheus-format metrics endpoint | Log retention 1 day on Free, 7 on Pro. Metrics endpoint is beta and allows 10 requests per minute; logs and usage 30 per minute. Its OAuth scopes do not cover logs, so a pasted token is the route |
| **GitHub** (`api.github.com`, existing) | The GitHub App's user token (device flow) | Workflow runs (already read), Dependabot alerts, code scanning alerts, secret scanning alerts | Three more read permissions on the App (owner's registration checklist changes). Code and secret scanning on private repositories need paid add-ons; secret scanning alerts need repository admin. 5,000 requests per hour shared with the user |

Consequences for the design:

- A hosted app has no CPU or memory to compare. In **All apps** it is ranked by requests, errors and response time where the provider gives them, and shows "not available" where it does not.
- For Vercel the dependable sources of errors and response time are our own: the error project (§7) and an uptime check on the hub (§5.2). Provider logs are a bonus with a short memory.
- Every adapter keeps to a request budget below the provider's limit, backs off on `429` with the provider's `Retry-After`, and polls in the background only for the signals a rule needs.
- Found while building phase 3: the Supabase logs endpoint this plan named, `logs.all`, is gone (the adapter's notes say it answers 410); the adapter uses its replacement, `logs`, with SQL built by the adapter over one `logs` table. The GitHub App needs the three added read permissions (Dependabot alerts, Code scanning alerts, Secret scanning alerts; GITHUB_APP_SETUP.md).
- Not confirmed and to be checked in phase 3: whether Vercel's runtime-log endpoint and Supabase's logs and metrics endpoints answer on the free plans, and the GraphQL endpoint address of Cloudflare.

## 10. Security

The agent is a new process on the user's servers and the hub a new public endpoint. Phase 8 does not start until the review of this section has passed (security work goes to the model AGENTS names for it).

| Threat | Mitigation |
|---|---|
| Agent is exploited | Unprivileged user, sandboxed unit, no listening TCP port, no shell-outs with caller text, parsers fuzzed on hostile input |
| Another local user talks to the agent | Socket permissions limited to the agent's group; requests are read-only except rule and configuration updates, which carry a per-host secret set at install |
| Binary is swapped on the way | Hash compiled into the desktop, verified on the host before install; release builds reproducibly from CI (release builds publish from a separate job; reproducibility is not shown yet, SECURITY.md section 11.3 R7) |
| The internet-facing intake is exploited | The hub runs as its own user in its own sandboxed unit, apart from the collector (ADR-057): no host logs, journal, agent data or Docker; only the agent's user reaches its socket, and writes need the per-host secret there too |
| Error intake is abused | Loopback listener behind TLS proxy, key per project, size caps before decompression and after, rate limits per key and address, no reflection of input, storage quota per project |
| Hostile content reaches the desktop | Everything from a host or an event is data: plain text only, length-capped, no automatic link opening |
| Secrets inside logs and events | Scrubbing at intake; log lines stay on the host and travel only when the user searches; the existing redaction of `crates/secrets` applies to what the desktop stores |
| Provider token leaks | Credential Manager only, read-only scopes where the provider has them (read-only scopes are advice shown before the token is pasted; the app cannot check them), fixed host allow-list per provider, no redirects, never in a log or error |
| Background polling does harm | No prompts, no new host keys, no writes; a stated budget; a visible switch per app |
| Notification shows private data on a lock screen | A setting for generic text ("1 alert in app A") |
| Docker access becomes root access | No `docker` group by default; a read-only gate with a fixed list of endpoints, held by a separate helper (MON-SPIKE-03, ADR-044). "`GET` only" would not be enough: the Engine API has `GET` paths for export, archive and secrets |
| Copyleft code enters the tree | §11; a line in `CONTRIBUTING.md`; licence audit (`tools/licenses`) covers the agent |

`SECURITY.md` gets these as requirements, with their tests, in the phase that builds each part.

## 11. Reference tools

We read what these tools do and decide what Senvakara does. We do not read their source to write ours, and no file, schema or text of theirs enters the repository. Checkmate, Capture, Loki and Grafana are AGPL-3.0; Senvakara is Apache-2.0. GlitchTip is MIT; the rule is the same.

| Reference | Taken as an idea | Done differently | Not planned |
|---|---|---|---|
| Checkmate | Monitor types (HTTP, port, ping, DNS, certificate, heartbeat), status window, automatic incidents, maintenance windows | Checks run on the user's own hub and are read over SSH; certificate expiry warns ahead of time | Public status pages, page speed, multi-region checks, gRPC, WebSocket and game-server monitors, team roles |
| Capture | Host and container metrics from one small agent | No HTTP port and no shared bearer secret; a Unix socket behind SSH. Per-unit and per-container use from cgroups | S.M.A.R.T. and RAID (need root) |
| Loki and its collector | Labels on sources (host, app, source, unit, level), search by label then text, count over time, positions so a restart resumes | No central log store: search runs at the source. A small filter language of our own, not LogQL | Multi-tenant storage, full metric queries over logs |
| Grafana | Shared time range, zoom, auto refresh, time-series, stat, table, log and state panels; rule states with a pending period, repeat interval and mutes | Fixed dashboards per component kind, designed to Senvakara's own `DESIGN.md` | Dashboard builder, plugin data sources, notification policy trees |
| GlitchTip / Sentry | Issues, grouping, releases, environments, regressions; SDK compatibility | One process with SQLite instead of a web stack; read in the desktop | Performance tracing, session replay, profiling |

## 12. Phases

One branch and one pull request per phase (`feat/monitoring-N`), a commit per task, the next phase branches from the previous one. Each task has its pass line in `TASKS.md`. A phase is finished when its gate has been observed, not when its code compiles.

| Phase | Scope | Gate |
|---|---|---|
| **0 — Spikes** | Seven spikes, records in `tools/spikes/`, no production code. ADR-044 to ADR-047 move from Proposed to Accepted or are rewritten | Every spike has a written result and a decision |
| **1 — Apps and live view** | App and component model, storage, `monitor-core`, host scan, Monitoring section with app list, All apps and Overview, live host and per-component metrics, agentless | Two apps on one test host and one on another show correct live numbers, checked against the host's own tools |
| **2 — Logs, access, security, charts** | Log search and live tail at the source, the filter language, access analytics, security events, the chart component, the Metrics tab over the live window | A known log line is found by text and by level; access counts match a count made by hand; charts hold the frame-rate gate of `TESTING.md` |
| **3 — Providers** | Connections screen, provider adapters, Deploys tab, provider data in Overview and Access, GitHub security alerts | Each provider shows real data of one real project with a read-only token; a revoked token ends in "connect again", never in an error dump |
| **4 — Alerts, tray, notifications** | Rule model and state machine, default rules, inbox, tray, background polling, desktop notifications, catch-up | A rule fires, notifies once, repeats on schedule, resolves; with the window closed the tray shows it; nothing prompts in the background |
| **5 — Agent** | The binary, install, update and remove modules, the setup flow, local store and rollups, rules on the host, history in every chart, events since cursor | Installed by one click on Debian, Ubuntu and Fedora test hosts; an event raised while the desktop was closed appears at launch; the resource budget is measured |
| **6 — Hub: uptime** | Check types, status window, incidents, maintenance windows, heartbeats, response-time history | A stopped service opens an incident within the stated window and closes it on recovery |
| **7 — Hub: errors** | Intake, grouping, issue life, scrubbing, DSN setup with snippets, then source maps | The four SDKs in scope deliver an error that lands in the right issue; a second, different error makes a second issue; a minified trace is readable after source maps |
| **8 — Hardening and release** | Security review and its fixes, hostile-input tests, the distribution matrix, licence notices, user documentation, changelog | The review has no open finding of high severity; `SECURITY.md` and `TESTING.md` record what was run |

**Spikes of phase 0**

| ID | Question | Decides |
|---|---|---|
| MON-SPIKE-01 | Static builds for `x86_64` and `aarch64` Linux from CI (and from a Windows PC without Docker): toolchain, size, bundled SQLite | Build layout, how the binaries ship |
| MON-SPIKE-02 | Unix socket through `direct-streamlocal` against stock sshd on Debian, Ubuntu and Fedora and after our own `ssh_hardening` module; the exec fallback | Transport and protocol framing |
| MON-SPIKE-03 | What an unprivileged user reads on real hosts: journal, auth and web server logs, cgroups, container names and logs | Group memberships, the Docker access method |
| MON-SPIKE-04 | `SystemTrayIcon` and a notification crate on Windows: close to tray, single instance, click-through, application identity | Tray lifecycle, the notification dependency |
| MON-SPIKE-05 | A time-series chart in the Slint software renderer with real series | The chart component's design and limits |
| MON-SPIKE-06 | A throw-away receiver in front of the SDKs for Next.js (browser and server), Laravel, Go and Android: endpoints, encodings and item types each one sends | Intake scope, fixtures for tests |
| MON-SPIKE-07 | Store size per host and day, agent memory and CPU on a 1 vCPU / 1 GB host | Retention defaults, the resource budget |

Phases 1 to 4 need no agent and can follow spikes 04 and 05 at once; spikes 01, 02, 03 and 07 gate phase 5, spike 06 gates phase 7.

**Results of phase 0 (2026-12-11)**

| ID | Result | Open after the spike | Record |
|---|---|---|---|
| MON-SPIKE-01 | Go. Both targets build with `cargo-zigbuild` from Windows and in CI; the CI binaries ran on six distributions and both architectures | A Windows build compared bit for bit with the CI build; size with a runtime | `MON-SPIKE-01-static-build.md` |
| MON-SPIKE-02 | Go. `direct-streamlocal` works on stock and hardened sshd; exec fallback works; framing written down | A Debian host; the refusal cases on OpenSSH 10; silent network loss | `MON-SPIKE-02-transport.md` |
| MON-SPIKE-03 | Go. Groups chosen; Docker through cgroups and a read-only gate, without the `docker` group | A Debian host, cgroup v1, Podman, the gate written in Rust, a real log rotation | `MON-SPIKE-03-unprivileged-reads.md` |
| MON-SPIKE-04 | Go for what needs no click: tray, close to tray, single instance, toasts, activation after exit | The owner's manual run of the clicks | `MON-SPIKE-04-tray-notifications.md` |
| MON-SPIKE-05 | Go. Rust-drawn image with min/max per pixel column; limits recorded | Full redraws off the UI thread; a real window and mouse input; a frame-rate gate in `TESTING.md` | `MON-SPIKE-05-chart.md` |
| MON-SPIKE-06 | Go for Next.js (browser and server), Laravel and Go; five envelope fixtures | The Android SDK on a device or emulator | `MON-SPIKE-06-sentry-sdk.md` |
| MON-SPIKE-07 | Store design and sizes measured by simulation; prototype cost read after 1.08 h | The day-long run of the real agent, moved by the owner to the gate of phase 5 | `MON-SPIKE-07-store-and-cost.md` |

**Status of phases 1 to 7 (2026-12-12).** Code for most tasks is on `integration/monitoring` and its lane branches; no gate above has been observed. Not built yet: the tray and desktop notifications (phase 4), the Set up monitoring screen and history in the charts (phase 5), the uptime screen (phase 6), the errors screen (phase 7), and all of phase 8 except the hostile-input tests. Not run: the desktop app, anything on Linux, any live provider. `TASKS.md` has the status of each task and `TESTING.md` section 11 what was and was not run.

**Prerequisites from the owner:** two or three throw-away test hosts (Debian or Ubuntu, and Fedora; one of them with Docker and a Compose app), one real project each on Vercel, Cloudflare and Supabase with a read-only token, and a domain or tunnel for the hub's intake address in phase 7.

## 13. Out of scope

Account sign-in and cross-device sync; notification channels outside the desktop (Telegram, mail, webhooks, phone push); public status pages; a dashboard builder; performance tracing, profiling and session replay; monitoring of Windows and macOS hosts beyond what the Overview already shows for this PC; hosts without systemd for the agent; cgroup v1; teams and roles; checks from several regions.

Each can return as its own decision. The hub's alert records are kept in a form a later channel could read, so adding one does not change the model.

## 14. Documents each phase updates

| Document | Change |
|---|---|
| `DECISIONS.md` | ADR-042 to ADR-048, moved to Accepted with their evidence; ADR-032 and ADR-034 marked amended |
| `AGENTS.md` | Rule 8 names the monitoring scheduler as the one allowed background poller (phase 4) |
| `ARCHITECTURE.md` | A monitoring section after §12 (phase 1), the agent and hub (phase 5) |
| `DATABASE.md` | Desktop tables (phase 1), the agent's schema (phase 5) |
| `API.md` | The agent protocol (phase 5), error intake (phase 7) |
| `SECURITY.md` | The requirements of §10 with their tests |
| `TESTING.md` | Gates and evidence per phase |
| `DESIGN.md` | Monitoring screens, charts, alert states |
| `TECH_STACK.md`, `THIRD_PARTY_NOTICES.md` | Every new dependency with its licence |
| `CONTRIBUTING.md` | The reference-tool rule of §11 |

## 15. Sources

Read on 2026-12-11. Pages change; a spike re-reads what it depends on.

- Slint `SystemTrayIcon`: <https://releases.slint.dev/1.19.0/docs/slint/reference/window/systemtrayicon/>
- Sentry SDK development documentation: envelopes <https://develop.sentry.dev/sdk/foundations/envelopes/>, authentication <https://develop.sentry.dev/sdk/foundations/transport/authentication/>, compression <https://develop.sentry.dev/sdk/foundations/transport/compression/>, rate limiting <https://develop.sentry.dev/sdk/foundations/transport/rate-limiting/>, event payloads <https://develop.sentry.dev/sdk/foundations/envelopes/event-payloads/>, grouping <https://docs.sentry.io/concepts/data-management/event-grouping/>, debug IDs <https://docs.sentry.io/platforms/javascript/sourcemaps/troubleshooting_js/debug-ids/>
- Licences: Checkmate <https://github.com/bluewave-labs/checkmate>, Capture <https://github.com/bluewave-labs/capture>, Loki <https://github.com/grafana/loki>, Grafana <https://github.com/grafana/grafana>, GlitchTip <https://gitlab.com/glitchtip/glitchtip-backend/-/raw/master/LICENSE>, Sentry SDKs (MIT) and `sentry-cli` (FSL-1.1) in their repositories under <https://github.com/getsentry>
- Feature descriptions: Checkmate <https://checkmate.so/features> and <https://checkmate.so/docs/uptime-monitoring/status-window>, Loki labels <https://grafana.com/docs/loki/latest/get-started/labels/>, Grafana alert evaluation <https://grafana.com/docs/grafana/latest/alerting/fundamentals/alert-rule-evaluation/>
- Linux: cgroup v2 <https://docs.kernel.org/admin-guide/cgroup-v2.html>, `/proc` <https://docs.kernel.org/filesystems/proc.html>, pressure <https://docs.kernel.org/accounting/psi.html>, Docker runtime metrics <https://docs.docker.com/engine/containers/runmetrics/>, Docker group <https://docs.docker.com/engine/install/linux-postinstall/>, `journalctl` <https://man7.org/linux/man-pages/man1/journalctl.1.html>

**Answered by phase 0:** the cgroup path of a plain systemd unit is `system.slice/<unit>.service` (seen on three hosts); SSH and sudo entries are in the journal on Ubuntu 24.04 and Fedora 45, under the identifiers `sshd` or `sshd-session` and `sudo`; the Go and Node SDKs do not compress; the PHP SDK posts to `/api/{id}/envelope/`; notifications use the `windows` crate, not a notification crate.

**Still not confirmed, each owned by a phase:** where sudo and SSH entries land on Debian (no Debian host was used; Debian 12 no longer installs rsyslog, so `auth.log` may be absent); the fields of `fail2ban-client status` (its socket is root-only, so the agent reads the log file); the endpoint path the Android SDK uses (its Java core uses `/api/{id}/envelope/`); the exact normalisation Sentry applies before grouping; the provider points listed in §9.1.
