# Security & Threat Model — Senvakara

**Status:** baseline security requirements for a highly privileged local-first remote-control tool. No security certification or completed implementation is claimed.

## 1. Assets and trust boundaries

**Sensitive assets:** host SSH credentials and keys, trusted host identities, ADB debugging authorizations, private source files, project APKs, terminal output, live screen/video/input, host filesystem access and saved sessions.

**Trust boundaries:** Windows UI↔Rust core; desktop↔Fedora SSH/agent; Linux host agent↔OS/ADB server; host↔Android; desktop↔remote desktop service; client↔VPN. Discovery messages are untrusted until authenticated.

## 2. Threats

| Threat | Consequence | Mitigation |
|---|---|---|
| Rogue LAN host / mDNS spoof | Fake remote host, credential theft | Verify SSH host key / agent identity; don't trust discovery alone |
| Exposed ADB TCP service | Unauthorized device access | Never bind remote ADB publicly; tunnel/authenticate; firewall |
| Compromised agent or overprivileged daemon | Host takeover | Least-privileged service, scoped operations, security updates |
| Wrong Android route/device | Unintended install/command/data leak | Bind host+route+transport, revalidate on action, explicit target confirmation |
| Command injection / path traversal | Host filesystem or shell compromise | Structured args, canonical paths, input checks, minimal permitted operations |
| Leaked credentials in SQLite/logs | Persistent host compromise | OS secrets store, redaction, minimal retention |
| Replay after network drop | Duplicate destructive action | Idempotency where possible; never blind replay side effects |
| Unauthorized screen/input sharing | Exposure/control of desktop or phone | Authenticated session, explicit user action, obvious active state, close/cancel |
| Malicious third-party binary | Code execution | Trusted source, hash/signature checks, dependency/license audit |

## 3. Secure defaults

1. No cloud login required; local-first.
2. All remote operations authenticated and encrypted; verify remote host identity on first trust and changes.
3. No `StrictHostKeyChecking=no`, trust-all TLS or insecure default endpoints.
4. Linux host agent should **not** run as root by default. Restrict privileges/operations.
5. ADB 5037 and other control listeners must not be exposed to untrusted networks; remote access uses protected route.
6. Wireless ADB pairing requires physical user approval via Android's supported workflow.
7. Do not persist raw secrets in SQLite, logs, analytics or exports.
8. Show target host/device clearly on sensitive operations (install/uninstall, shell, control input, file overwrite).
9. Default no background mirroring/recording or clipboard sync without user request.
10. Errors must disclose enough to act but not dump credentials or internal secret paths.

## 4. Authentication and authorization

**SSH:** public key preferred, host-key pinning/verification, minimal credential prompting. Password support can exist with OS secret storage.

**Agent:** mutual authentication, explicit first-time pairing and ability to revoke trust; encryption via established libraries. Message schema and pairing protocol selected only after PoC/security review.

**Android:** requires Android ADB authorization; Senvakara cannot override device-side permissions. Host-local ADB identifiers must be checked against expected route at operation time. Multi-user Android policy is out of scope.

**Desktop protocols:** prefer secure RDP/VNC configurations and warn when endpoint lacks required encryption/authentication. Clipboard and input sharing are explicit.

**Embedded RDP (ADR-041, proof of concept, not run against a real server).** `mstsc.exe` stays the default. The embedded client runs IronRDP in a separate helper process, `senvakara-rdp.exe`, one per probe or session, started with no arguments and no extra environment and spoken to over its stdin/stdout only (no listener). The server's leaf certificate is pinned by its SHA-256 fingerprint, trust on first use: a probe reads it without any credential, the user accepts it, and the pin lives in `rdp_settings.cert_fingerprint`. The helper checks the pin inside the TLS handshake with its own verifier (not `ironrdp-tls`), requires TLS, prefers NLA, refuses Standard RDP Security, refuses a TLS-only answer from a host trusted with NLA, refuses redirects and opens no clipboard, drive, smart card or audio channel. A changed certificate ends the session and is never pinned unless the user replaces the old pin knowingly (the backend compares and swaps); a new address or port drops the pin. The app refuses to start a session without a pin and sends the password only in the same write as the Connect message that carries the pin, from wiped memory; it is never in argv, the environment, SQLite, a log or `Debug` output. A saved password is a Senvakara-owned Credential Manager entry (`password_ref`), removed with the host or when its address or user changes; `TERMSRV/` entries are never read. Everything the helper sends is untrusted: frame buffers are allocated only after the declared size passed the limits (8192 pixels a side, 16,777,216 pixels), other messages are capped at 4 KiB, and a malformed message kills the helper; a watchdog kills every helper after its job or deadline, and every helper sits in a Windows job object that ends it when the app process ends, also after a crash. A host that selects Standard RDP Security, or answers without negotiation data, is refused before TLS; for a host trusted with NLA any weaker answer is refused as a downgrade. Input is sent as fast-path only when the server advertised it. A session without NLA does not prove the password, so "Remember" then saves it only after the user confirms in the pane that the desktop signed them in; nothing is saved when the session ends first. Known gaps: password copies inside IronRDP/sspi and the stdin buffer are freed but not wiped; the server's Unicode and extended mouse input flags are not checked; old servers without TLS 1.2 or with RSA key exchange only cannot connect.

## 5. Credential and secret storage

Store private keys/tokens using OS-backed APIs when possible. Database should hold only opaque references and nonsecret metadata. Never place secrets in frontend source, localStorage, environment examples, session export or verbose logs. Document secure import, rotation, revocation and wipe behavior.

The one secret kept outside Credential Manager is the sudo password of a Workflows host: after sudo accepted it, it is held in process memory only, per host, for 15 idle minutes (section 6). It is never in SQLite, a file, a log or a graph.

SSH password authentication is supported (TASKS CRED-01), including servers that only take the password through one hidden keyboard-interactive prompt; nothing else a server asks is answered with it. SSH passwords, key passphrases and keychain private keys live only in the OS credential store (Windows Credential Manager, ADR-025) and never in SQLite or logs; the database holds opaque references and non-secret metadata (label, algorithm, public key, certificate). A password is never read back into the UI. RDP credentials are stored as `TERMSRV/<address>` (ADR-026) and removed when the host is deleted. The host key is checked before any credential is sent.

GitHub access (ADR-032): the app signs in as a GitHub App through the device flow, so no client secret exists in the app (the device flow and the refresh of its token need none) and there is no callback or listener. The user's expiring access token (8 h) and refresh token (6 months) are stored in Credential Manager like any secret; SQLite (`github_accounts`) holds only their opaque references, the login and the expiry, never a token. One app-wide lock covers sign-in, refresh and sign-out; a refresh stores the new pair, updates the row and only then deletes the old secrets, and a crash in between ends in "sign in again". Sign out deletes both secrets here; the app cannot revoke the authorization through the API without a secret, so revoking it is the user's step on GitHub. A personal access token stays possible as a secret setting of a repository node and then wins for that node (a fine-grained token limited to one repository). A token is read right before a GitHub call, sent only to GitHub as a Bearer header, then dropped; it is not sent to a host, a script, argv, SQLite or a log, and an error never contains it. The browser is opened only on a user's click and only for `https://github.com/` addresses, with the address as one argument and never through a shell string. The deploy key a Deploy from GitHub node needs is made on the host (the private half never leaves it) and registered on the repository read-only by the PC through the API, so a compromised host holds a read-only key for one repository and no token; a writable copy of the key is refused. Not verified: any real GitHub call.

## 6. Remote execution policy

Use typed commands with executable and arguments; avoid implicit shells, especially on agent. Provide capability- and action-level checks. Operations that mutate host/devices require user initiation or explicitly trusted recipe configuration. Restrict file roots if an agent manages files; avoid path traversal and symlink races. Cap execution duration/output and support cancellation.

Workflow host steps follow ADR-030 (reviewed or user-written bash, settings as quoted `SV_*` exports, the sudo password on stdin; the password is cached in memory as described below). Changes that can lock the user out are guarded (ADR-031): the host schedules its own rollback before the change, and only a new sign-in afterwards cancels it; SSH hardening refuses to remove the way the current session signs in; a module runs only on the systems it declares. Amended 2026-12-04: a guarded step has two phases: `prepare.sh` installs what the change needs (nothing that can cut access) before the rollback is armed, and the guarded `apply.sh` then runs under its own limit `apply_secs`, which must end at least 60 s before the rollback is due; a rollback found to have run already is reported as a failure that tells the user to check the host, with what `check.sh` then says, never as a restore. After a guarded SSH port move the connection that proved the new port replaces the pooled one, and a later move compares with the port Hosts names. The host security posture check is read-only and runs without sudo, only on a user action; it never claims compliance with a benchmark.

Workflow secret settings (ADR-033) live in Windows Credential Manager; the graph, SQLite and exports hold only the reference. A value is read right before its node runs and reaches the host only on the script's stdin (after the sudo password, between nonce markers read by a fixed launcher), never in the script file, argv or a log; the run tab and log file mask it. Scripts write secrets only into root-owned files of mode 0600 (`.env` of Docker apps, the tunnel token file). Service health checks run as the signed-in user without sudo and never receive secrets; Remove runs only after a confirmation that names the host and never deletes data. Docker apps publish ports on 127.0.0.1 unless the user chooses otherwise, because Docker's published ports bypass ufw.

**Sudo password cache (ADR-037, WF-PROD-28).** This replaces "asked per run". A password that sudo accepted is kept per host in memory (`crates/app/src/wfrun/sudo_cache.rs`, wiped when dropped, never shown by `Debug`) and reused for 15 minutes counted from its last use, so quick node actions do not ask each time. Expiry is checked when the cache is read; there is no timer. A password is stored only after a successful sudo check. It is dropped when sudo rejects it, when the host disconnects or is deleted (amended 2026-12-04: also when a pooled connection is found closed and opened again), on Forget in the sudo dialog and when the user leaves Workflows (`apps/senvakara/src/tabs.rs`); closing the app ends the process memory. It is never written to disk, SQLite, a log, a graph or an export. Dumping the memory of the running process is outside the threat model above. A password typed for a host is used before a cached one. Not verified: a wrong password in the running app (the test hosts sign in as root, where sudo accepts anything), the Forget row and expiry in the running app; expiry and the drop on rejection are unit tested.

**Node actions (ADR-038).** Start, Stop, Restart and Test of a node run fixed scripts that ship with the app (`wfrun/action.rs`); the unit or compose project comes from a validated `[service]` table and is passed as separate arguments, and there is no free-form command box. Install, Stop and Restart are refused by the backend unless the request says the user confirmed (`confirmed` in `workflow_node_action`), so a caller that skips the dialog gets an error before anything reaches the host; the dialog states the risk class of the action. Node states and details are read as the signed-in user without sudo, in the one batch per host that Watch already runs. The two details that need root, the firewall rules and the unit's last journal lines, are read only by an explicit call (`workflow_node_detail_root`: one exec of a fixed script, 20 s, with the sudo password), never by Watch or a state read; their text is masked with the node's secrets and the sudo password before it is shown.

**Before and without a run.** Check only (dry run) uploads and runs only `check.sh` of each step, prepared like a real step; `key.sh`, `apply.sh`, `rollback.sh` and `health.sh` are never sent, nothing is armed or rolled back, and a step on a system its module does not support is reported as unsupported without sending any script. Preflight is one read-only script per host as the signed-in user (never sudo) plus the sudo password check: sign-in, supported system, sudo, free disk on `/` (a blocker under 200 MiB), memory and listening ports (warnings). A blocker stops the run before the confirmation. Each node has a risk class (low, medium or high) derived in `crates/workflow/src/risk.rs` from its guard, its permissions, user scripts and the action; a manifest `risk` can replace the level but keeps the reasons. The confirmation names the scope and the risk, and a high-risk run needs the button "Run, I understand the risk". A risk class explains; it does not enforce, and the permissions of ADR-030 still decide what a node may do.

**Masking.** A secret value is masked as `[secret]` in the run tab, the log API and the log file, as typed and in derived forms: base64 (standard and URL-safe, with and without padding, and at byte offsets 0, 1 and 2 inside longer encoded text), percent-encoded, hex and JSON-escaped, also when a form is split across output chunks (`crates/workflow/src/redact.rs`, `wfrun/log.rs`). Stated limits: a value shorter than 4 characters is not masked and a derived form shorter than 6 characters is dropped, because either would blank out ordinary text; other encodings (compression, other alphabets, a value the script splits itself) are not caught. A script must still never print a secret.

**Outputs (WF-PROD-34).** A step may print `SV_OUT <key> <value>`. The values are stored in `workflow_step_outputs` (SQLite) and offered to later nodes as `SV_IN_<NAME>`, also on other hosts and from an earlier run. Outputs must never carry a secret: a value that equals a secret of the run is stored masked, but nothing else is checked, and secret outputs between nodes do not exist by design. Caps: 32 outputs per node, 1,024 bytes per value, no control characters.

**Importing and exporting (ADR-040).** An exported workflow file carries no host or device binding and no secret setting. Nothing in an imported file is trusted: bindings and secret settings are removed again, every id is made new, the import grants no permissions and every script that came with it is marked unreviewed. The UI and the backend both refuse to run, remove or health-check a node with an unreviewed script until the user has opened and marked each such file as reviewed (`crates/workflow/src/review.rs`). Amended 2026-12-04: a setting whose value runs as a command (`executes = true`: the build command of Deploy from GitHub and the command of Device shell command) is marked unreviewed too when the file gives it a value, and is held back the same way until it is marked in Settings ("Review this command") or typed anew; a mark that names nothing any more is dropped on load. A file is read up to 4 MiB. Node ids are limited to `[A-Za-z0-9_-]{1,64}` (`valid_id` in `crates/workflow/src/graph.rs`) because they reach file names in the run folder on the host (`<id>-files`, `<id>-<n>-<script>`, `wfrun/remote/script.rs`); a graph with another id has a problem that blocks the run, and a version 1 graph has its unsafe ids renamed on load.

**Copy files (WF-PROD-35).** The built-in node `automation.copy_files` copies one file or folder from another SSH host of the same workflow to the host it runs on, streamed through this PC in 256 KiB chunks as the signed-in user on both ends (no sudo), written as `<name>.part` and renamed when complete. SHA-256 of every file is computed on both hosts and compared; on a difference the node removes what it wrote and the step fails. It refuses an existing destination unless `overwrite` is on and stops above `max_bytes` (1 GiB by default, 20 GiB at most). The source host is a node id, so the graph holds no address. Its risk class is medium (it writes files on a host). Amended 2026-12-04: with `overwrite`, an existing destination file is moved aside and put back if the final rename fails (SFTP version 3 renames only onto a free name and the pinned russh-sftp offers no `posix-rename@openssh.com`), so the old file is never lost first. Known and not fixed: the node is serialised on its target host only, so another step writing the same source path at the same time makes the checksum fail. Not verified: cancel in the middle of a transfer on real hosts (covered against the in-process SSH host) and files near the size cap.

**RHEL family (ADR-035, WF-PROD-30).** The anti-lockout guard works the same on dnf hosts. SSH hardening refuses a port move while `sshd.socket` is active, when SELinux gives the port to another type, when firewalld is enabled but stopped, or when no zone opens the current session's port; otherwise the new port gets the SELinux label `ssh_port_t` and is opened in firewalld before sshd reloads. The firewall node on firewalld adds the SSH ports first, to the runtime and the permanent configuration, without a reload that would drop runtime-only rules of other tools. Rollback undoes only what the change recorded (the firewalld rules and the label it added, or the saved `/etc/firewalld` copy). SELinux is never switched off. Not tested: a moved SSH port with its label on a real host and either rollback (firewall, SSH) on Fedora; Rocky, AlmaLinux and RHEL run only in the container jobs in CI.

GitHub (ADR-032): the app's only HTTPS client lives in `crates/adapters-github`. Its destinations are `api.github.com` for everything except sign-in, and exactly two pages on github.com for sign-in and refresh (`/login/device/code` and `/login/oauth/access_token`, POST only), over https only; the address is checked right before each request, with no redirects followed (so the token cannot be sent to another host), a 15 s timeout and answers capped at 1 MiB; owner, repository and branch are checked before they reach a URL. A Deploy from GitHub node clones over SSH against a pinned copy of GitHub's ed25519 host key with `StrictHostKeyChecking=yes` (no trust on first use). The node runs the repository's own build as root, so it asks for the root, install and shell permissions like a shell command, and for the sudo password like any root step; there is no webhook, listener or automatic deploy.

## 7. Data plane safeguards

Encrypt tunnels; separate media from control messages; bound logcat buffers, video frames and transfer queues; avoid persisting screen streams. Verify file destination and checksum where reasonable, prevent unintended overwrites and keep copy logs redacted.

## 8. VPN and internet access

Start on local Wi-Fi/Ethernet. Later use established VPNs like WireGuard/Tailscale to provide reachability; VPN alone does not replace per-host auth. Never require public port forwarding for raw ADB. mDNS discovery is not an authentication mechanism and may not traverse VPN.

## 9. Incident and vulnerability handling

**Reporting a vulnerability.** Do not open a public issue. Report it privately through GitHub: [Report a vulnerability](https://github.com/mycoderisyad/senvakara/security/advisories/new) (Security tab of the repository). Include the version, what an attacker can do and the steps to reproduce. There is no security email address. Only the latest release gets fixes; the project is pre-1.0 and has one maintainer, so no response time is promised, but a report is acknowledged as soon as it is read and the reporter is credited in the fix unless they ask otherwise.

Still open: a maintenance plan; tracking dependency advisories and agent compatibility. Document revoking host trust, disabling agent, removing keys and disconnecting Android debugging.

## 10. Mandatory security tests

- MITM/changed SSH host key rejected.
- Unpaired agent actions denied.
- Unauthorized Android debugging denied.
- Swapped/stale route never silently targets another device.
- Agent cannot execute unauthorized arbitrary shell strings.
- No sensitive data in logs/database.
- Ports and default binding verified, firewall-tested.
- Process stream cancellation and large input resilience.

**References:** [API.md](API.md), [ARCHITECTURE.md](ARCHITECTURE.md), [TESTING.md](TESTING.md).
