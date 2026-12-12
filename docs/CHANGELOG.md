# Changelog — Senvakara

Changes to documentation and (later) shipped product are tracked separately. Format inspired by Keep a Changelog; no released binary is implied.

## [Unreleased]

### Added — App monitoring (Phase 13, in work)

On the branch `integration/monitoring` and its lane branches; not released. Unit tests pass, but the Monitoring screens have not been seen in the running app, nothing has run on a Linux host and no provider has been called. Status per task: `TASKS.md` Phase 13; what was not run: `TESTING.md` section 11.

- Monitoring section beside Workflows: a list of apps with their state, an "All apps" table that sorts by any column (CPU in percent of one core, memory; later columns say what they need), a "Hosts" page, and per app an Overview with every component and why a value is missing. Add, rename and delete apps; "Add components" scans a host and adds only what you tick. (MON-IMPL-11 to 15)
- Metrics tab per component: CPU, memory with its limit, processes and disk rates over the last 60 minutes, kept in memory only while Monitoring is open. (MON-IMPL-16, 21)
- Logs tab per app: search with a query, a time range and paged results, count over time, live tail with a count of dropped lines, a reason per source that cannot be read, and log files named by path, remembered per component. Sources are journald, Docker and files, read over SSH. (MON-IMPL-17, 18)
- Access tab per app with a web server site: requests, error rate, bytes, response-time percentiles, status classes, top paths and clients, read from nginx and Caddy access logs on demand, with a hint when no response time is logged. (MON-IMPL-19)
- Security tab per app: failed and accepted logins, sudo, bans, listening ports, accounts, authorised keys, pending security updates, changes since the previous read and the last posture check, per host; certificate expiry of an app's https endpoints, read through a TLS handshake made on the app's host (needs `openssl` there). The tab does not show the certificate date yet. (MON-IMPL-20)
- Connections page for provider tokens (Vercel, Cloudflare, Supabase) kept in Credential Manager, with the permissions to grant, a check before saving, recheck, reconnect and removal; provider components can be added to an app from a connection or from GitHub. (MON-IMPL-22, 23)
- Deploys tab with deployments, build logs (Vercel), health, domains, traffic and GitHub security alerts (Dependabot, code scanning, secret scanning). (MON-IMPL-24 to 27)
- Alerts: default rules per component and host that can be edited, muted, removed and reset; an alert engine on live reads and provider polls; an inbox with acknowledge, timed mute, history and a jump to the cause; open-alert counts on app rows, in "All apps" and on the Monitoring entry. (MON-IMPL-28 to 30)
- Background polling while the window is hidden, for apps with the background switch on, every 60 s by default and never under 30 s, reading only what an enabled rule needs. The window hides to a tray icon when "Keep running in the tray" is on, which starts it. (MON-IMPL-32)
- The Linux monitoring agent (`apps/senvakara-agent`) for `x86_64` and `aarch64`: a store in three tiers, collectors for the host, units and containers, log followers with saved positions, rules that keep running while Senvakara is closed, and events since a cursor. It ships with the app, hash-checked from build to install. (MON-IMPL-34 to 38)
- The `Monitoring agent` workflow module installs, updates and removes the agent (its data is kept) and installs a read-only Docker gate; the agent reads container names, logs, restarts and health through that gate. (MON-IMPL-39)
- Desktop side of the agent: history for charts, missed alerts caught up after a start, rules handed to the host, install, update and remove as a workflow run. (MON-IMPL-40)
- Agent set-up, update and removal from the Hosts page: each host card shows the agent's state, "Set up monitoring" opens a dialog with the agent's options and asks for the sudo password of the run, and Update, Check again, Remove agent and Forget agent are on the card. (MON-IMPL-40)
- Agent history in the Metrics charts: with an agent on the component's host the 6 h, 24 h, 7 d and 30 d ranges can be picked and the part before the 60-minute live window is read from the agent; without an agent those ranges are locked and the tab says why. (MON-IMPL-40)
- Tray icon with Open and Quit and desktop notifications for alerts, with settings under the Alerts tab (keep running in the tray, generic notification text, the background interval, the background switch per app). Starting Senvakara a second time shows the window of the first. (MON-IMPL-31, 33)
- Monitoring hub: uptime checks (HTTP and HTTPS, TCP, DNS, certificate, ping), status window, incidents, maintenance windows and heartbeats; error intake for the unmodified Sentry SDKs with grouping, issue states, regressions and scrubbing; the `Monitoring hub` workflow module, which publishes intake through Caddy, nginx or Cloudflare Tunnel. (MON-IMPL-42 to 44, 46 to 48)
- Errors hub: upload of source maps from the bundler plugins (artifact bundles) with an upload token per project; stack frames of browser errors are resolved to their original file, line and function before grouping. (MON-IMPL-50, hub half)
- Monitoring: Hub page to set up, update and remove the hub on a host with an agent; Uptime tab with checks, history, incidents, availability and maintenance windows; Errors tab with projects, issues, symbolicated stack traces, DSN keys, SDK snippets and source maps. Alerts about an issue open it on the Errors tab. All apps has an Uptime column. Not yet seen in the running app and not run against a hub. (MON-IMPL-45, 49, 50)
- Hostile-input tests for every parser of `monitor-core`, the intake listener and the desktop's agent client. (MON-IMPL-52)

### Changed — App monitoring

- `crates/metrics` is absorbed into `crates/monitor-core` (ADR-049); the host metrics on Home read the same values through it.
- The GitHub client uses the shared HTTPS client of `crates/adapters-providers` with a closed list of hosts (ADR-046).
- The GitHub App needs three more read permissions for the security alerts (GITHUB_APP_SETUP.md).
- The monitoring hub runs as its own service and user, `senvakara-hub`, instead of inside the agent; the agent passes the desktop's hub requests to it and collects its notices. Its data moves to `/var/lib/senvakara-hub`. Run `Monitoring agent` and then `Monitoring hub` again on a host that has a hub: until the second run the hub and its proxy sites are down. Built, not run on a host. (ADR-057, MON-IMPL-56)

### Security — App monitoring

From the review of MON-IMPL-51; the requirements, findings and open items are in `SECURITY.md` section 11.

- Monitoring security review: followed log paths refuse FIFOs and symbolic links; user FUSE mounts are not measured; the Docker gate is reachable only by the agent's user; the hub counts issue rows toward a project's quota, throttles new-issue notices, splits large issue pages, bounds slow clients (partly: `SECURITY.md` section 11.3, H-M3) and source-map parsing, and scrubs more event fields; the desktop accepts from an agent only what its own host may say; provider errors and stored notes are redacted; removing the agent or hub takes the proxy sites down first; the release token is read-only while builds run.
- The internet-facing hub no longer shares the collector's process, user and sandbox: it cannot read host logs, the journal, the agent's data or Docker, only the agent's user can open its socket, and the agent's unit allows no IP socket at all (`SECURITY.md` section 11.2, R3; ADR-057).

## [0.5.0] - 2026-12-07

### Added — Embedded Remote Desktop, proof of concept (ADR-041, DESK-IMPL-01)

- "Open here" on a Remote Desktop host opens it inside a tab through an embedded client that runs in a helper process (`senvakara-rdp.exe`). The host's certificate is shown and must be accepted first (trust on first use); a changed certificate is shown next to the trusted one and is never replaced without asking; the password is asked for afterwards and can be remembered. "Check certificate", "Forget certificate" and "Forget saved password" are in the host's actions. "Open in Remote Desktop" (mstsc) stays the default and is offered whenever the embedded client cannot connect. Tried by hand against one real server (Ubuntu with xrdp, TLS only): the certificate was pinned, the session connected and the picture was shown. Network Level Authentication, and a Windows host at all, are not tested yet.
- A Remote Desktop host can be a workspace panel: the panel picker lists such hosts under "RDP", and the desktop is asked for in the panel's size.
- On a host without Network Level Authentication the password is no longer saved as soon as the session starts (such a host starts a session with a wrong password too): with "Remember" ticked, the pane offers "Save password" once the desktop is on screen.
- The helper process ends with Senvakara, also after a crash (Windows job object). A host that offers only Standard RDP Security is named as such instead of a general protocol error, and input respects what the server says it accepts.
- The third-party notices list the helper's dependencies.

### Added — Editor and workspace usability round (UX-01..14)

- Run this frame: run only the nodes of one frame (and the frames wholly inside it), in run order, from the frame's menu, the frame settings or Ctrl+Enter, with the same checks and confirmation as every run; past runs show it as "Frame run".
- Run selection: run only the selected nodes, in run order, with the same checks and confirmation as every run.
- Check this node, Check this frame and Check selection: a dry run of only those steps; past runs name the mode.
- Zoom to fit (Shift+1) and zoom to selection (Shift+2); the zoom controls moved from the top toolbar into the canvas tool bar.
- Each frame on the canvas shows how its steps stand in the latest run or check ("Running 2/5", "3/5 done", "1 failed", "Up to date"), with a status mark, next to its title.
- "Tidy up this frame" in the frame menu lays out only the nodes in that frame and the frames inside it; the frame keeps its top-left corner and nothing outside it moves; one Undo. When the tidied frame would grow over a node or frame beside it, the item is unavailable and says so, instead of taking that node into the frame.
- The workflow editor's left panel has a "Layers" tab beside "Nodes": the canvas as a tree of frames and nodes in canvas order. A click selects the item and pans it into view, frames fold with their chevron, and the arrow keys, Home, End and Enter work on the list.

### Changed — Editor and workspace usability round

- An empty workspace panel now picks its content from a list grouped by Terminal, Files, Desktop, Screen and Logcat, with a search field that filters as you type.
- The workflow canvas tools (Hand tool, Undo, Redo, Auto layout) are icon buttons in a bar at the bottom centre, with tips that give the name, the shortcut and, when unavailable, the reason.
- A frame's title sits at the top left of the frame in body size (it was drawn half way down).
- The workflow editor's side panels have a header with their title (Nodes, Settings) and a collapse button, which stays over the canvas corner as a small bar while the panel is collapsed; the two panel buttons left the toolbar. Each panel's inner edge can be dragged to change its width (a double click restores it).
- The workflow editor's side panels keep their width and whether they are shown between sessions.
- Every icon-only button shows a tooltip (name, shortcut where one exists, why when disabled); tips stay inside the window and open below buttons at the top edge.

### Fixed — Editor and workspace usability round

- Auto layout no longer moves nodes out of their frames: each frame, nested frames included, moves and resizes with the nodes it holds, an empty frame keeps its size, and one Undo restores nodes and frames.

## [0.4.0] - 2026-12-04

### Added — Workflows production round (WF-PROD-01..35, ADR-035 to ADR-040)

- **Run engine**: a run starts up to three hosts at once; each host still runs its steps one at a time, in order. Edges can carry a condition (on success, on failure, always), a node can continue on error, have its own time limit and retry. Only a step the machine refused before the script started is retried by itself (twice); a failed script is retried only when the node asks for it, and a lost connection or a timeout never is.
- **Run modes and history**: Run this node, Run from here, Retry failed and Check only. Check only (dry run) runs just `check.sh` and says per step whether it will change something, is up to date, is unsupported or unknown; nothing is applied. Past runs can be listed and opened, with each step's log read in pieces. A run records how it started, the graph it ran with its SHA-256 and, per step, the attempt, the failure kind, the duration and the script that ran (variant, source, SHA-256).
- **Live status**: cards and the Outline say Waiting, Running since, Done in, Failed (with its kind) or Skipped (with its reason); a run bar shows the mode, the state, steps done and Cancel, Open log and Retry failed. No new timer.
- **Before a run**: preflight reads each host once (sign-in, supported system, sudo, free disk, memory, ports in use) and lists blockers in the inspector. The confirmation names the scope and the risk of the run; a high-risk run needs "Run, I understand the risk".
- **Canvas**: select several cards (Ctrl or Shift click, a rectangle, Ctrl+A) and move them together with a 16-unit snap (Alt skips it); select and delete edges; copy, cut, paste and duplicate (new ids, anchors unbound, no secret values); frames with a title and one of eight colours (Ctrl+G, Ctrl+Shift+G); one styled context menu per target; every shortcut calls one command. The drag itself runs in Slint, so Rust is called on press, on release and about every 33 ms for the edges.
- **Workflow management**: a workflow menu (rename, duplicate, templates, import, export, delete), a save chip with Retry, export and import as JSON, and four templates (VPS baseline, Docker host, web server, PostgreSQL host) in a gallery. Imported scripts show "Review script" and are not run until each file is marked as reviewed.
- **Different systems**: the app reads each host's system once (distribution, version, package manager, init, sudo, Docker, SELinux, firewall tool, memory) and picks the script variant for it. Twelve modules now have dnf variants for Fedora and the RHEL family: system update, automatic updates, swap file, network kernel settings, time sync, Docker, Nginx, PostgreSQL, sudo user, SSH hardening, Firewall (firewalld) and fail2ban (Fedora, Rocky and AlmaLinux, not RHEL itself). The inspector shows which script file will run. Other modules say "not supported" on those systems before a run. The module test harness gained Rocky 9 and Fedora 44.
- **Node actions and states**: 21 modules name their systemd unit or compose project. A node shows Not installed, Running, Degraded, Stopped, Failed, Needs apply, Unknown or Not supported, and offers Install, Start, Stop, Restart and Test for that node only ("(this node only)"). Stop, Restart and Install ask first.
- **Sudo password**: asked once per host and kept in memory for 15 minutes of use; dropped when sudo rejects it, when the host disconnects, on Forget and when you leave Workflows. Never written to disk.
- **Live details**: a card shows a one-line summary (service state and age, memory, restarts, ports, containers, database answer, resources) and the inspector a Live section, read in the same one call per host as the node states. Firewall rules and recent log lines need root: they are read only when you ask, through the sudo prompt.
- **Outputs and inputs**: a step can print `SV_OUT key value`; a later node, also on another host or from an earlier run, receives it as `SV_IN_<NAME>`. A missing input stops the step before its script. WireGuard, Valkey and Uptime Kuma declare outputs.
- **Copy files**: a built-in node copies one file or folder from another SSH host of the workflow, through this PC, and compares SHA-256 on both ends.
- **Icons**: every module has its own icon. No third-party logo is bundled (see `apps/senvakara/resources/BRAND_GLYPHS.md`).
- **Tools**: `cargo run -p senvakara-app --example wf_prod_probe` checks the engine on real test hosts (modes default, `seed`, `modules` and `phase5`; see TESTING.md section 10).

### Changed — Workflows production round

- **Dragging on empty canvas selects instead of panning.** Pan with Space+drag, the middle button, the wheel or the Hand tool (H); a hint at the bottom left says so until the first press.
- **"Undo layout" is gone.** Undo and Redo cover every edit, layout included, up to 100 steps.
- **A run starts up to three hosts at once**, so the log lines of different hosts interleave.
- **Run log files are named `step-<ordinal>.log`** in `runs/<run id>/`.
- **The firewall node is called "Firewall"** (it drives ufw or firewalld).
- **A pending save is written when the window closes.** An edit made in the last 500 ms before closing used to be lost.
- Crossing edges of different kinds stack by kind (dashed below, down edges on top) instead of graph order.
- The Workflows toolbar gives up pieces in a fixed order as the window narrows and needs 854 px of page width with both panels open.
- PostgreSQL lists Fedora 44 and later only (PGDG has no repository for 43); Docker lists Fedora 43 and later; fail2ban does not list RHEL (EPEL there needs a subscription step).
- The stored graph is version 2 (a version 1 graph opens unchanged; one made by a newer Senvakara is refused), node ids are limited to letters, digits, `-` and `_` (an unsafe id of an older graph is renamed on load), and the database is at version 9 (see DATABASE.md). Runs older than 90 days beyond the newest 200 of a workflow are deleted after a run, with their logs.

### Fixed — Workflows production round

- Firewall and fail2ban ended silently under `pipefail` when `sshd -T` failed (for example before `/run/sshd` exists); both go on with the session's port now.
- The page was wider than a 1280 px window after the toolbar grew, which cut off Run and the inspector.
- A long checkbox label in the inspector widened the panel and pushed its close button off screen.
- On Fedora, the PostgreSQL detail said `ready=unknown` because PGDG keeps `pg_isready` out of `PATH`; it now reads "PostgreSQL 18 accepting connections".
- The network kernel settings node did not create `/etc/sysctl.d` on a host without it.
- Docker's dnf script picked `iptables-legacy` on Fedora 44; it now installs `iptables-nft` when the host has no iptables, and shows the service log when Docker does not start.
- The module test harness's `lint.sh` variant rule tripped shellcheck SC2015.

### Security — Workflows production round

- The sudo password is no longer asked per run; it is cached in memory per host for 15 idle minutes and never stored (SECURITY.md section 6, ADR-037).
- The backend, not only the UI, refuses to run, remove or health-check a node whose script came from an imported file until it is marked as reviewed. An import carries no host binding, no secret and no permission.
- Logs mask a secret also as base64 (standard and URL-safe, three alignments), percent-encoded, hex and JSON-escaped, across chunk boundaries. Values under 4 characters are not masked; other encodings are not caught.
- Stop, Restart and Install are refused by the backend without the user's confirmation. Firewall rules and journal lines, which need root, are read only on request and never by Watch.
- Check only sends nothing but `check.sh`. Outputs between nodes must never carry a secret; Copy files compares SHA-256 on both ends; node ids can no longer shape a file name.

### Changed — Phone screen and page headers

- **Rotate turns the view, not the phone**: each press turns the phone's picture a quarter clockwise in its pane, and touches and the wheel follow the turned picture. Asking the phone itself to rotate changed nothing on screen whenever the app in front locks its orientation (the MIUI launcher is portrait only).
- The phone's buttons under the screen (Back, Home, Recents, Notifications, Rotate, Volume down, Volume up, Power) are icon buttons, and all eight show at any pane width.
- **"ADB on each host" removed** from Devices: a plugged-in phone shows up as a card by itself.
- Hosts, Devices, Keychain and Workspaces no longer repeat the page name as a heading; the line of state ("1 of 4 hosts reachable") sits in the toolbar after the search field.

## [0.3.0] - 2026-11-29

### Added — Workflows canvas (WF-IMPL-01, in progress)

- **Workflows** section next to Automations: create, rename and delete workflows; add nodes from a searchable palette (SSH host, This PC, Android device, Android actions, Flutter build and deploy, Wait, Custom script); drag cards; drag from a card's right handle onto another card to connect (action to machine = "runs on", action to action = "runs after", switchable to "uses the service of"; loops are refused). The inspector edits a node's title, machine, settings and scripts (bundled scripts show "Custom script" when edited and can be restored) and lists every problem that blocks a run, worded on the node and the card. Pan by dragging the canvas or the wheel, zoom with Ctrl+wheel or the toolbar (50–200 %, around the pointer). Changes are saved half a second after they are made, view position included. Running a workflow is not available yet (the run engine waits for WF-SPIKE-02); Run says so.
- Saved Automations recipes are converted once into workflows at start; the recipes stay as they are.
- **Automations removed**: Workflows replaces it. Saved recipes are already workflows (converted at start); the Flutter build-and-deploy form is the "Flutter build and deploy" node; run history is under Recent runs in the workflow panel, and each card says how its step ended in the last run. Path settings have Browse.
- **Outline**: a keyboard list of the workflow's nodes next to Canvas; the inspector's "Connect to" connects without a pointer.
- **Run a workflow**: Run asks with every machine and step named, then follows the run in a tab. Host steps run as bash over SSH (ADR-030): `check.sh` decides whether anything needs doing, `apply.sh` does it, and the check runs again; root steps use the sudo password typed in the workflow panel for that run only. Stop ends the running script and every process it started. A failed step skips the steps that wait for it; each step's output is kept in a log file next to the database.

### Added — Server setup and security in Workflows (WF-IMPL-02..05, in progress)

- **Security and networking nodes** for Debian 12+ and Ubuntu 22.04+ hosts (refused on other systems): System update, Automatic security updates, Sudo user with SSH key, SSH hardening (password sign-in off, root sign-in limited, optional new port), Firewall (ufw, SSH allowed first), fail2ban for SSH, Network kernel settings, Swap file, Time zone and time sync. Each looks first and changes only what is not already set.
- **Safety net for SSH and firewall changes**: the host undoes the change by itself after 3 minutes unless Senvakara signs in again on a new connection; a failed change is undone at once. Turning passwords off is refused while Senvakara itself signs in with a password, and root sign-in off while it signs in as root. A new SSH port is named in the run confirmation, and Hosts follows once the sign-in on it worked.
- **Security posture of a host**: "Hardened N/M" on SSH host cards and a Security section in the inspector with each control, what it was judged on, and Fix to add the node that sets it right. The check only reads, without sudo, and runs when a workflow opens (connected hosts, older than 5 minutes), after a run, or on Refresh. It is a hardening overview, not a compliance audit.
- **Add VPS baseline** in the Workflows toolbar adds the usual first steps for a new server, chained in order.
- The script picker in the inspector lists every script of a node (guarded nodes have a `rollback.sh`).

### Added — Quick Install catalog in Workflows (WF-IMPL-06..08, in progress)

- **19 install nodes** for Debian 12+ and Ubuntu 22.04+, each following its vendor's documentation with versions pinned where the vendor allows: Docker Engine with compose, Node.js, Python; PostgreSQL, Redis, MariaDB; Caddy (optional reverse proxy with automatic HTTPS), Nginx, Cloudflare Tunnel, WireGuard; and Docker apps Uptime Kuma, Forgejo, S3 object storage (SeaweedFS, since MinIO's community edition is no longer maintained), Grafana + Prometheus + node exporter, Vaultwarden, Umami, Meilisearch, Adminer and Mailpit. Docker apps listen on 127.0.0.1 unless you choose otherwise.
- **Service health** on the card and in a new Service section of the inspector (Running, Degraded, Stopped or Unknown, with what was seen): checked right after an install, when a workflow opens (connected hosts), after a run and on Refresh, read-only and without sudo. An install whose service is still stopped afterwards fails.
- **Remove from host** in the Service section runs the node's remove script after a confirmation that names the host; data the service created stays on the host and the log says where.
- **Secret settings** (passwords, tokens, keys) are saved to Windows Credential Manager from the inspector and shown only as "Stored"; runs hand them to the host without writing them to a file or a command line, and the run log shows `[secret]` in their place.

### Added — Architecture and monitoring in Workflows (WF-IMPL-09..13, in progress)

- **Upstream services on the canvas**: a node that uses a service (through "uses the service of", at any depth) which was Stopped, Degraded or Unknown at its last check says "Upstream <name> stopped" on its card, next to its own state or in place of "Not run yet"; the inspector lists every such service, worst first, and the connection from it is drawn dotted in the warning colour. Run names each step that uses such a service before it starts. Nothing new is checked: the marks come from the health already taken, and a service never checked marks nothing.
- **Monitoring nodes** for Debian 12+ and Ubuntu 22.04+ hosts: Systemd service, HTTP endpoint (status code, optional text in the answer, timeout; no credentials, no redirects, certificates checked), TCP port, Disk use (Degraded from a limit you set, Stopped when full) and Docker container (its state and its own health check; needs the signed-in user in the docker group, otherwise Unknown). They install nothing and never use sudo: they report through the same read-only health check as installed services, with the state as a word and what was seen, and can be the service other nodes use. In a run a monitor checks once, and a stopped one fails its step and skips the steps that use it; Run names each as a read-only check.
- **Watch** in the workflow panel: while it is on, the open workflow's read-only health checks run again every 30 seconds, minute, 2 or 5 minutes, one command per connected host per round, so cards and upstream marks stay current. It runs only while the Workflows section is on screen (another section or tab, or a minimised window, pauses it; coming back resumes it), turns off when another workflow is opened, never connects a host that is not connected, never starts a round while the last one is still checking, and never runs install or check scripts or sudo (ADR-034).
- **Auto layout** on the Workflows canvas (tool bar in its top-right corner, or Ctrl+L): cards are arranged left to right in run order, one lane per host or device, with no card covering another; cards in the same column keep the order you gave them. **Undo layout** (or Ctrl+Z) puts every card back until you make another change.
- Workflows canvas: straight connections now reach the cards they join (they stopped short of both ends), and dragging a card repaints less (about 45 % of one core down to about 25 % at 1280x800 in a 50-node workflow).

### Added — GitHub and deploy in Workflows (WF-IMPL-14..18, in progress)

- **Sign in to GitHub** (Workflows, repository node): the app signs in as a GitHub App through the device flow. "Sign in with GitHub" shows a short code; you enter it at github.com/login/device in your browser ("Open GitHub" opens the page, "Copy code" copies the code). The node then shows "Signed in as <login>" with "Install on repositories..." (the App only reaches repositories you install it on), "Choose repository..." (a list of what the account reaches) and "Sign out...". One account serves the whole app; its tokens are in Windows Credential Manager, SQLite keeps only references, the login and the expiry, and the token is refreshed by itself before it expires. Sign out deletes both secrets here; revoking the authorization is a step on GitHub. A sign-in you leave waiting is cancelled when you leave the Workflows section. Until the GitHub App is registered and its client ID is set in the build, sign-in says it is "not set up".
- **GitHub repository node** (Integration): names a repository (`owner/name`) and a branch. It needs no machine and runs nothing on one: in a run it asks GitHub from this PC whether the signed-in account can see the repository and names the branch's newest commit. Optionally the node can keep a personal access token instead (a fine-grained token limited to that repository, with Contents, Metadata and Actions read, plus Administration read and write if a Deploy from GitHub node uses it); when set it is used for that node instead of the account. Tokens are saved to Windows Credential Manager, a personal one shown only as "Stored" and masked in the run tab and log, and sent to GitHub only; they never go to a host. A wrong token, a missing repository, a missing permission and a rate limit each get a sentence that says what to do.
- **Deploy from GitHub node** (Deployment, Debian 12+ and Ubuntu 22.04+): connect a repository node to it with "uses the service of". The host makes its own deploy key; Senvakara registers the public half on the repository from this PC as **read-only** (once; a key that can write is refused), so the token never reaches the server. The host then clones or updates the repository over SSH against a built-in copy of GitHub's ed25519 host key (checked, never trusted on first use) and builds with `docker compose up -d --build` or a command you write, optionally restarting a systemd unit. A run with nothing new says "Up to date"; a new commit is deployed by the next run. Because it runs the repository's own build as root, it asks for the same permissions as a shell command and the sudo password per run. Remove stops what the deployment started and keeps its folder, key and Docker volumes; the deploy key on GitHub has to be deleted there.
- **Commit and CI on the canvas**: the repository card says "CI passed", "CI running", "CI queued", "CI failed" or "No CI runs" with a mark, and the inspector shows the branch's newest commit. A token without the Actions permission (the App's or a personal one) still shows the commit, with "CI unknown". A Deploy node whose repository's checks failed is marked through its connection like any stopped upstream.
- **When GitHub is asked**: when a workflow opens (nodes not asked yet), after a run, on Refresh and in Watch rounds, and only while the Workflows section is on screen; not on a timer of its own. Answers are kept in memory only; Senvakara reuses unchanged answers (ETag) and pauses when GitHub says the rate limit is reached. Only `api.github.com` is contacted, plus the two sign-in addresses on github.com while you sign in or the token refreshes, over https, without following redirects.
- **Not included**: no webhook or listener, so nothing deploys when you push; a deploy is a run you start and confirm. Not yet tried against real GitHub or on a real server (see TASKS WF-IMPL-14..18); the GitHub App is not registered yet.

### Added — Catalog expansion in Workflows (WF-IMPL-19, WF-IMPL-20, in progress)

- **Six more nodes** for Debian 12+ and Ubuntu 22.04+ hosts, bringing the catalog to 52: Valkey (from the distribution's packages; Ubuntu 22.04 has none and is refused), Tailscale (from Tailscale's apt repository; with an auth key it signs the machine in to your tailnet, and a change that cuts off Senvakara's own connection is undone by the host, like SSH hardening), Go (official archive, checked against its SHA-256), n8n (Docker container with its data in a volume), TLS certificate (days left on the certificate a host and port present) and Memory use (memory and swap use against limits you set). The last two are read-only monitoring nodes.
- Module developers: the module test harness in `tools/module-test/` runs every bundled module's scripts in fresh Debian 12/13 and Ubuntu 22.04/24.04 containers, with CI in `.github/workflows/modules.yml`. See TESTING.md section 2a and `tools/module-test/README.md`. The CI workflow has not run on GitHub yet.

### Changed — Workflows panels (WF-IMPL-21)

- **Room for the canvas**: two buttons in the Workflows toolbar hide and show the node list and the settings panel, and the button at the top of the sidebar collapses it to its icons (on every page). The choices last until the app is closed.
- **Node categories fold**: a click on a category heading in the node list folds or unfolds it, and each heading says how many nodes it holds. Only Host is open at start, so the list fits without scrolling. A search shows every match, whatever is folded.
- **Workflows toolbar fits the window**: in a narrow window the workflow picker shrinks and the long labels go (New workflow becomes its plus, the zoom steps make way for the zoom itself), so nothing is cut off down to the smallest window size; in a wide window Run and the buttons beside it now sit at the right edge, in line with the settings panel.

### Fixed — Workflows

- A node's log file now keeps the output of all its scripts (check, apply, check); each script used to overwrite the one before.
- The PostgreSQL node's health check said Unknown when PostgreSQL was not installed; it now says Stopped, as for every other install node (found by the module test harness; module version 2).

## [0.2.2] - 2026-11-24

### Changed — toolbar, SSH quick connect, empty states, SFTP overhaul

- **Single-row toolbar & SSH quick connect**: `PageToolbar` is one row with the same order on every page: the page's actions on the left with the filled add button first (New host, Add over Wi-Fi, New key, New workspace, New recipe), then the compact search field, and Refresh at the far right. On Hosts, the search bar doubles as a Termius-style SSH quick-connect bar (`Find a host or ssh user@hostname...`) with an inline **Connect** pill that accepts `ssh user@host`, `ssh -p port user@host`, `ssh -l user host`, `user@host[:port]`, and IPv6 targets. Matching saved SSH hosts open straight into a terminal (after host-key verification if untrusted); new targets open the Quick Connect host form pre-filled with address, port, and username.
- **Empty states without a button**: the empty views of Hosts, Devices, Keychain and Workspaces no longer carry a button. The add button stays in the toolbar, in the same corner whether the list is empty or not, and the empty state names it in its sentence. The empty state is also centred in its frame now (its content used to sit 32 px low, down to the bottom border).
- **SFTP UI/UX overhaul**: Redesigned the dual-pane SFTP view for a cleaner edge-to-edge layout modeled on Termius — clickable host-switcher pill (replacing the separate **Change** button), toggleable compact inline **Filter**, quiet **Actions** dropdown, tinted folder breadcrumbs, full-bleed file table, and removal of the bottom **Copy to other side** footer bar.
- **SFTP file management, right-click menu & full Actions dropdown**: Added backend and local support for **Rename** (`F2`), **Delete** (`Delete`, recursive on folders without following symlinks, always gated by a confirmation dialog), **Edit Permissions** (`chmod` with Owner/Group/Public R/W/X checkboxes and live octal preview on SSH hosts), **Hide/Show Hidden Files** (`Ctrl+H`), **Select All** (`Ctrl+A`), and **Close** (disconnect side back to host picker), available from both the right-click context menu and the **Actions** dropdown.

### Fixed — 2026-11-24

- **The menu next to "+" opens what is picked**: a click on a shell or host in the tab strip's menu closed the menu and opened nothing, because the row closed the menu before it told the strip what was picked. The same order was in the `Select` drop-down (Settings, Automations), which is fixed too. Ctrl+Shift+1 to 9 were not affected.
- **A delete that fails says so**: when a file or folder could not be deleted in the SFTP pane, the message was cleared by the listing that follows the delete. It now stays over the new listing.

### Internal — 2026-11-24

- `files-view/pane.slint` (1,050 lines) is split by what each part draws: `header.slint` (place, filter, Actions menu), `path-row.slint` (Back, Forward, Up, path), `strips.slint` (new folder, rename, permissions); `pane.slint` only puts them together. `files/manage.rs` and `inventory/quick_connect.rs` lost their repeated blocks; renaming and deleting on this PC are plain functions with tests in `files/local.rs`.

### Documentation — 2026-11-21

- Established project name **Senvakara** (working name, availability checks pending).
- Split initial product brainstorming into 14 Markdown files.
- Defined device-centric multi-host architecture: Windows USB, Fedora USB and authorized Wi-Fi ADB in one registry.
- Documented SSH, SFTP, local/WSL terminal, RDP/VNC, scrcpy, monitoring, workspaces, cross-host Flutter deployment and automation.
- Added phased roadmap, MVP boundary, security requirements, proposed SQLite model, API contract, tests and AI coding agent rules.

### Documentation — 2026-11-21 (planning update)

- Generalized remote host target from Fedora to generic Linux; Fedora remains the reference test host (ADR-013).
- Added ADR-014..017: remote ADB via SSH port-forward, no bundled `adb.exe`, candidate library set, embedded streaming approach.

### Changed — 2026-11-22 (after 0.2.0)

- Idle CPU on Home: a health sample now redraws only that host's card instead of rebuilding every list, and this PC's disk is read for free space only. Measured 1.20 % of one core before, 0.86 % after (60 s, release build, Intel GPU).
- The default renderer is Slint's software renderer instead of FemtoVG/OpenGL: the Intel OpenGL driver kept a time-critical thread busy at about 0.5 % of a core with no frames drawn. Idle on Home is now 0.10–0.23 % of one core. `SLINT_BACKEND=winit-femtovg` brings OpenGL back. Settings shows the renderer in use.
- The window title bar is asked to be dark whatever the Windows theme (winit window theme). Seen dark on a PC whose Windows theme is already dark; not yet checked with the light theme.
- Internal, no behaviour change: the app's largest source files were split into smaller modules (`apps/senvakara/src` and `ui`), and `docs/AGENTS.md` now points at the Rust guideline skill in `.claude/skills/rust-guidelines`. Evidence under QA-06 in `docs/TASKS.md`.

### Added — 2026-11-22 (SFTP tab, drag and drop, folders, host to host; not yet released)

Built and tested against in-process fakes; not yet tried by hand in the running app or against a real host (see FILE-DND-01, FILE-DIR-01 and FILE-H2H-01 in `docs/TASKS.md`).

- "SFTP" on the New Tab page and in the palette opens a tab named **SFTP**: this PC on the left, and on the right "Connect to host" with a **Select host** button. The list it opens has a search field, the SSH hosts (subtitle "ssh, user"; connected ones say so), the phones that are available and a **Local** button. Choosing a host that is not connected connects it; a host whose key is not trusted yet shows the host-key dialog first and is listed once the key is accepted. Either side can show another place with **Change**; this replaces the drop-down of places.
- The file list has the columns Name, Date Modified, Size and Kind. A click on a header sorts by it, a second click turns the order around; folders always come first. On a host the type and permissions ("drwxr-xr-x") are shown under the name. A path bar shows the folders down to the current one, each one clickable, with Back and Forward; a click next to it (or Actions > Type a path) brings back the typed path. A **Filter** field keeps the names that contain the text. **Actions** has Refresh, New folder (this PC and hosts; a phone says why not), Copy to other side and Type a path.
- **Drag and drop**: rows can be dragged to the other list or onto a folder of either list; everything selected goes along, and dragging a row that is not selected selects it first. The drop runs the same checks and questions as Copy to other side (phone confirmation, "Replace existing file?"). Files and folders dropped from Windows Explorer are uploaded to the side that shows a host or a phone (the side the pointer was over last, else the other one); with no host or phone on either side a note says so.
- **Folders** are copied with everything in them between this PC and a host and between hosts: the folders are created first, then the files, as one job with progress over the whole tree. Cancel stops between files and removes the file in progress. Links are not followed and are counted in the result ("2 links or unsupported items skipped"). A folder that already exists asks first; "Replace" merges into it. Folders to or from a phone are still refused, with a message.
- **Host to host**: a file or folder is copied from one SSH host to another through this PC without a temporary copy on it, 256 KiB at a time, with progress and Cancel. The destination is written as `<name>.part` and renamed when the size matches; a failed or cancelled copy removes it. The same host on both sides works for a different folder; copying onto the same place, or a folder into itself, is refused.

### Added — 2026-11-22 (New Tab page and shell menu, not yet released)

Built and unit-tested; not yet tried by hand in the running app (see TAB-NEW-01 and TAB-NEW-02 in `docs/TASKS.md`).

- "+" and Ctrl+Shift+T now open a **New Tab** page instead of a PowerShell tab: a search field over recent connections, all hosts, the shells of this PC, phones and SFTP. Up, Down and Enter choose; Esc clears the search or closes the page. What is picked takes the page's place in the tab strip. Remote Desktop opens in its own window and leaves the page open with a note.
- A chevron next to "+" lists the local shells (Windows PowerShell, PowerShell 7, Command Prompt, Git Bash, WSL distributions; only the ones installed), then hosts, then phones. Ctrl+Shift+1 to 9 open the first nine entries.
- New local shells: PowerShell 7, Command Prompt and Git Bash. Shells are looked for in the background at startup and when Home is refreshed, no longer on the UI thread.

### Changed — 2026-11-23 (interface restyle and fixes, not yet released)

Built, unit-tested and the Home screen looked at in the running app; the other screens and the fixed flows still need a manual pass.

- New look, measured from Termius's dark theme: navy surfaces, 14 px Inter (bundled, OFL) instead of a font name Windows did not have, 36 px controls with 10 px corners, host cards with a filled colour tile, pill-shaped session tabs, a sidebar with the product name, and page headers with a state line. Hosts and Devices are now separate pages, and empty lists say what to do. The accent stays Senvakara's teal.
- Home has a Refresh button (hosts, phones and the local shell list).
- Window shortcuts (Ctrl+Shift+T, W, K, 1 to 9, Ctrl+Tab) keep working after switching to a Files, screen, logcat or remote desktop tab.
- Copying several files that already exist at the destination asks about each one in turn instead of silently skipping all but the last; a cancelled or failed copy refreshes the destination list; replacing a file on a host is now written to a temporary name first, so cancelling keeps the old file.
- A local shell that fails to start no longer jumps to Home; on the New Tab page the error appears there.
- Host form: a tag typed but not added is kept on Save; removing one host no longer closes the form of another; a VPN path may share the address on another port; changing only the letter case of a Remote Desktop address asks for the password again. Remote Desktop hosts no longer count towards "reachable" or appear under "ADB on each host", and a failed launch selects the host so the error shows.
- Phones: a confirmed deploy runs only for the phone that was confirmed; a hidden screen tab no longer converts or draws frames; deploys inside recipes no longer appear as stand-alone deploys; Wi-Fi scan results can be clicked to fill the field; searching no longer drops the selected phone; card actions on a phone respect an unsaved host form; restarting logcat no longer repeats lines.
- Recipes ask before unsaved edits are dropped; closing a Run tab right after starting cancels the run; closing a workspace with unsaved layout changes asks first.
- Phones on a Linux host now appear as soon as the host is opened in any way (a terminal, Files, a desktop, or Connect in the host form), not only after the separate Connect action. adb installed under `~/Android/Sdk` is found too; a host without adb says so under "ADB on each host", and a phone the host's ADB may not open (Linux udev permissions) is shown as "No permission" with what to do. Checked on the reference Fedora laptop: a Redmi 5A on its USB appeared after opening the host through SFTP.
- A question that comes up while another dialog is open now waits for it instead of replacing it.
- A screen tab that is not on screen no longer decodes video at all; when it comes back the phone is asked for a fresh picture (scrcpy "reset video", control type 17, checked against the scrcpy v3.3.3 source). Not yet tried with a phone.
- Remote Desktop hosts open with the user name filled in, also without a saved password: Senvakara writes a small `.rdp` file (address and user only, never a password) under its data folder and opens it with `mstsc.exe`. Not yet tried against a Windows target.
- An encrypted private key now asks for its passphrase before Save, in the Keychain and for a key file in the host form.
- Drop-down lists use the app's own style; session tabs that do not fit scroll sideways and the active tab is kept in view.
- SFTP is a pinned tab next to Home, as in Termius (also "Open SFTP" in the command palette); it left the New Tab page. Every page now has the same toolbar: search on top, then the page's own actions on the left in one button style (New host, Add over Wi-Fi, New key, New workspace, New recipe), Refresh on the right. Automations has less text: one short line per card, the Flutter path only when something is wrong, content kept to a readable width.

### Added — 2026-11-22 (host credentials and Keychain, not yet released)

Built and unit-tested; not yet tried by hand in the running app (see HOST-UI-02, CRED-02 and DESK-IMPL-04 in `docs/TASKS.md`).

- New host form in the inspector, laid out as cards: Address, General (label, parent group, tags), "SSH on [port] port", Credentials and Startup snippet. A host can sign in with a password, a key from the Keychain (with its certificate), a key file as before, or a security key through the Windows OpenSSH agent. A saved password is shown only as "Password saved", with Replace and Remove. Hosts that sign in with a key file keep working and open in the same form.
- **Connect** in the form saves the host and opens it: for a new SSH host the host-key question comes first, then the terminal.
- Remote Desktop hosts: choose "Remote Desktop" while adding a host. Its card opens it in Windows' own Remote Desktop client (`mstsc.exe`); the password is kept in Windows Credential Manager. Changing the address or user name of such a host asks for the password again.
- Hosts on Home are grouped by parent group (hosts without one first), and search also finds a host by its user name, group or tags.
- Keychain section: add an SSH key by pasting it, importing a key file or dragging the file from Explorer onto the window; add a key with its certificate or a FIDO2 security key by its public key; edit and delete keys. A key that a host still signs in with cannot be deleted. Private keys and passphrases go to Windows Credential Manager and are never shown again.
- The startup snippet of a host is stored as plain text with the host, not as a secret.

### Changed — 2026-11-23 (toolchain and Slint upgrade, not yet released)

- Built with Rust 1.100.0 (was 1.94.1) and Slint 1.19.0 (was 1.18.1). CI and the new release workflow pin the same Rust version, so Clippy in CI matches local builds. Checked: fmt, Clippy with `-D warnings` and `cargo test --workspace` pass; the app starts and Home draws with the dark title bar. Not yet checked by hand: terminal, SFTP, mirror and remote desktop on Slint 1.19.
- Release workflow (`.github/workflows/release.yml`): a `vX.Y.Z` tag builds the NSIS installer and a portable zip on GitHub and publishes them as a GitHub Release; it can also be run by hand for a build artifact only.
- Third-party notices regenerated for the new dependency versions.

## [0.2.0] - 2026-11-22 (built, not yet signed off)

Installer `senvakara_0.2.0_x64-setup.exe` (NSIS, per-user) is built but has not been run; install, upgrade from 0.1.0 and uninstall are untested.

### Changed

- The desktop app is now a native Slint application (`apps/senvakara`, ADR-023). The Tauri + React app of 0.1.0 was removed; it remains in git history.
- Navigation: an inventory Home (Hosts, Devices, Workspaces, Automations, Settings) with an inspector, and every session as a tab: terminals (PowerShell, WSL, SSH, tmux), Android screen, logcat, dual-pane files (PC, host, phone), remote desktop, workspaces, automation runs. Command palette on Ctrl+Shift+K.
- Backend moved into the UI-independent crate `crates/app`. Only one Senvakara instance per data folder can run.
- Terminal emulation (`alacritty_terminal`), H.264 decoding (`openh264`, ADR-024) and the VNC client (`vnc-rs` on the SSH channel) are native; WebView2 and Node.js are no longer needed.
- Idle memory about 51 MB private (0.1.0: 204 MB); startup 0.14–0.50 s.

### Known gaps

- Many flows were exercised only up to their confirmation, or not on hardware (a phone behind the Linux host, two mirrors, Flutter deploy, recipe steps other than wait). See TESTING §9 and TASKS Phase 8.
- Idle CPU on Home is higher than 0.1.0 (0.73 % of one core against 0.08 %).
- Folder copy in Files, a forced-dark title bar, Tight/JPEG rectangles in remote desktop and the WebCodecs diagnostics page (replaced by a decoder self-test) are not there.

## [0.1.0] - 2026-11-21

First Windows installer (`Senvakara_0.1.0_x64-setup.exe`, NSIS, per-user, no admin rights; not code-signed, so Windows SmartScreen may warn). Third-party notices ship in the install folder.

### Added

- Desktop shell (Tauri 2 + React + TypeScript) with sidebar navigation; unbuilt sections state their planned milestone.
- Local terminal tabs: Windows PowerShell and each installed WSL distribution (ConPTY), resize, close kills the process.
- Diagnostics view: WebCodecs codec support and H.264 round-trip check for the local WebView2.
- Hosts: add/edit/remove Linux hosts, first-connect host-key verification dialog, changed-key warning, connect/disconnect, detected OS/arch/ADB shown per host.
- SSH terminal tabs alongside local tabs.
- Files: browse remote folders over SFTP, upload/download with progress, cancel, and confirmation before replacing files.
- Key passphrases stored in Windows Credential Manager; local SQLite stores only metadata.
- Redacted application log in the user's local app-data folder.
- Devices: Android phones from this PC and from connected Linux hosts in one list, labelled with host and route; Info and confirmed one-shot Shell bound to the exact device; rename/forget; live updates without polling.
- Device page: screenshot (save as PNG), streaming logcat with filter, user-app list with APK install/uninstall, device file browser with push/pull — every mutating action confirms the exact device and route.
- Live screen mirroring with touch, scroll, keyboard and device buttons for phones on this PC and on connected Linux hosts (bundled scrcpy-server v3.3.3, hash-verified).
- Add phones over Wi-Fi (Android 11+ Wireless debugging): network scan, pairing code, connect/disconnect, through this PC or a connected Linux host.

- Overview dashboard: live CPU, memory, disk, network and uptime for this PC and connected Linux hosts.
- Hosts show whether the host has a graphical session; Desktop shows the host's X11 session in a Senvakara pane with mouse and keyboard (requires x11vnc on the host; loopback-only, one-time password, stopped on close).

- Automatic reconnect of hosts after a connection loss (bounded backoff, stops on authentication problems or when you disconnect).
- tmux-backed SSH tabs that survive disconnects and reattach with ↻.

- Workspaces: save and reopen 1/2/4-panel layouts mixing terminals (incl. tmux), phone screens, logcat, files and remote desktops; panels that cannot run explain why and offer to connect the host.

- Send files straight from a Linux host to any phone, or from a phone to a Linux host, with progress and a size check — nothing is stored on this PC.

- Deploy: build a Flutter app on this PC and install it on any phone (including phones on another host), optionally launch it and show its log; step-by-step status, cancel, and run history.

- Network paths: give a Linux host extra VPN addresses (WireGuard, Tailscale, … that you already run; addresses seen on the host are offered with one click). Senvakara uses the LAN address when it can and falls back to a VPN address automatically when you are away, always requiring the same trusted host key; phones behind the host keep their identity, and ADB is never exposed.

- Automations: save recipes of steps (install/uninstall APK, launch app, wait, shell command, screenshot, Flutter build & install) for one phone, with explicit per-recipe permissions; every run shows all steps and the exact target for confirmation, stops at the first failure, can be cancelled and is kept in history.

### Changed

- Release builds unwind on panic, so a failure in one session does not close the whole app (NFR-02).
- Placeholder Senvakara app icon instead of the framework's default.

### Fixed

- Device availability shown after a restart no longer reflects the previous session.

## Versioning guidance

When the app is released, use entries such as:

```md
## [0.1.0] - YYYY-MM-DD
### Added
- ...
### Changed
- ...
### Fixed
- ...
### Security
- ...
```

Do not fabricate versions, release dates, benchmark results or working features.
