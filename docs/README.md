# Senvakara

> **One Application. Every Device. Unified Control.**

Senvakara is a **local-first unified remote access and development control center**. Its Windows desktop client manages local and remote computers, WSL environments, and Android devices attached by USB or authorized wireless debugging, even when the Android device is physically attached to another managed computer.

**Status:** version **0.5.0**, pre-1.0. Milestones M0–M8 are implemented and verified on the reference hardware (see [TASKS.md](TASKS.md) evidence and [TESTING.md](TESTING.md) §9), followed by the Workflows canvas (0.3.0) and the Workflows production round (0.4.0, [TESTING.md](TESTING.md) §10). Not finished: RDP (`DESK-IMPL-01` deferred, `DESK-IMPL-04` open in [TASKS.md](TASKS.md)), and GitHub sign-in in Workflows, which waits for the GitHub App to be registered ([GITHUB_APP_SETUP.md](GITHUB_APP_SETUP.md)). Windows builds are published on [GitHub Releases](https://github.com/mycoderisyad/senvakara/releases) from version tags; the installer is not code-signed. History is in [CHANGELOG.md](CHANGELOG.md), benchmarks in [TESTING.md](TESTING.md) §6.

## What it does

- **Hosts:** add a Linux host, trust its host key, connect and reconnect, alternative VPN paths to the same host, capability detection.
- **Terminals:** PowerShell, WSL and SSH, with tmux reattach.
- **Files:** SFTP, Android push and pull, direct host-to-device transfers.
- **Android:** one device registry across hosts (Windows USB, a Linux host's USB, Wi-Fi debugging), wireless pairing, shell, apps, logcat, screenshot, screen mirroring with input (scrcpy server, embedded).
- **Remote desktop:** X11 through on-demand x11vnc over an SSH tunnel. Wayland is not supported.
- **Metrics:** CPU, memory, swap, load, disk and network of Linux hosts, read over SSH from `/proc` and `df`.
- **Monitoring (in work, not released; plan and status in [MONITORING.md](MONITORING.md) and [TASKS.md](TASKS.md) Phase 13):** group what runs on your SSH hosts and provider accounts into apps, with state, metrics, logs, access, security, deploys and alerts per app; an optional agent and hub on your own hosts for history, uptime checks and error tracking.
- **Workflows:** a canvas of hosts, devices and steps. Host steps run as bash over SSH (`check.sh`, `apply.sh`, check again), root steps with a sudo password kept in memory only. 53 bundled modules in `crates/workflow/modules/` (security, networking, runtime, database, app, monitoring, deployment, integration, Android, automation) for Debian 12+ and Ubuntu 22.04+; twelve also have dnf variants for Fedora and the RHEL family. Check only (dry run), preflight, run history, templates, import and export.
- **Workspaces:** saved layouts of sessions.

## Reference setup

> **Terminology:** "Fedora" in these documents means the *reference Linux test host*. Senvakara targets generic Linux remote hosts (see ADR-013); behavior must not depend on a specific distribution.

- Windows laptop: primary desktop client; local PowerShell/terminal, WSL, and USB Android devices.
- Fedora laptop: remote Linux host, reached on the same Wi-Fi/Ethernet LAN or over a user-managed VPN; exposes its terminal, desktop, SFTP, metrics, and USB-attached Android devices through authenticated mechanisms.
- Android devices: may be attached via USB to **either host**, or paired for **ADB over Wi-Fi**. More than one can be managed concurrently.
- Test VPSes for Workflows modules (see [TESTING.md](TESTING.md) §10).

## Guiding idea

Choose a **device and an action**, not which remote machine or ADB command to navigate manually. A global registry links devices to their hosts and available connection routes.

## Documentation map

| File | Purpose |
|---|---|
| [PRD.md](PRD.md) | Product problem, users, requirements, acceptance criteria, scope |
| [AGENTS.md](AGENTS.md) | Working rules and change workflow (AI coding agents and people) |
| [ARCHITECTURE.md](ARCHITECTURE.md) | System boundaries, control/data planes, flows, failure behavior |
| [TECH_STACK.md](TECH_STACK.md) | Technologies, trade-offs, validation status |
| [DESIGN.md](DESIGN.md) | UX behavior, visual design tokens, navigation, states |
| [TASKS.md](TASKS.md) | Staged backlog with checkboxes and evidence |
| [ROADMAP.md](ROADMAP.md) | Milestones and exit gates |
| [DATABASE.md](DATABASE.md) | SQLite schema and migrations |
| [API.md](API.md) | Proposed agent protocol contracts and versioning |
| [TESTING.md](TESTING.md) | Test matrix, acceptance tests, perf/security checks |
| [SECURITY.md](SECURITY.md) | Threat model, trust boundaries, credential/device protections |
| [DECISIONS.md](DECISIONS.md) | Architecture decision record log, decisions vs. proposals |
| [MONITORING.md](MONITORING.md) | Plan of the app monitoring round (Phase 13): model, agent and hub, alerts, phases and gates. Not built yet |
| [GITHUB_APP_SETUP.md](GITHUB_APP_SETUP.md) | Owner's checklist to register the GitHub App that Workflows signs in with |
| [CHANGELOG.md](CHANGELOG.md) | Release history |

## Repository layout

```
apps/senvakara/        desktop app (Slint UI): src/ Rust controllers, ui/ .slint views, resources/ notices
crates/
  app/                 headless service layer used by the UI (hosts, terminals, files, Android, mirroring, remote desktop, workflows)
  core/                shared ids, target descriptors and error model
  storage/             SQLite persistence and migrations (no secrets)
  secrets/             Windows Credential Manager access and log redaction
  metrics/             Linux host metrics read over SSH (/proc, df)
  workflow/            workflow graph model, bundled module catalog (modules/), templates, run plans (no I/O)
  adapters-ssh/        SSH PTY, SFTP, local port forwarding (russh)
  adapters-adb/        ADB host protocol: devices, tracking, transport-scoped shell
  adapters-pty/        local ConPTY: PowerShell and WSL
  adapters-scrcpy/     scrcpy client: video stream and control messages over ADB
  adapters-github/     GitHub REST client for Workflows
tools/
  bench/               whole-process benchmark (Node)
  licenses/            THIRD_PARTY_NOTICES generator (Node)
  module-test/         container test harness for the bundled workflow modules
  spikes/              throw-away experiments behind decisions (canvas, SSH exec)
  test-fixtures/       code-less test APK
docs/                  this folder
.github/workflows/     ci.yml (fmt, clippy, tests), modules.yml (module harness), release.yml
```

Adapter crates have `examples/` with small probes against real hardware.

## Setup / running

Prerequisites (Windows): Rust 1.100 (MSVC build tools, which also compile the bundled OpenH264 source). For Android features the user's own Android platform-tools (`adb`, not bundled — ADR-015). No Node.js and no WebView2 are needed to build or run the app; Node.js is only used by the scripts in `tools/bench` and `tools/licenses`.

```powershell
cargo run -p senvakara          # run the desktop app
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Set `SENVAKARA_DATA_DIR` to a scratch folder to run on separate data.

Linux host PoC spike: `cargo run -p senvakara-adapters-ssh --example poc_linux -- <host> <user> <SHA256:host-key-fingerprint> [private-key]`.

Workflow engine probe on real test hosts: `cargo run -p senvakara-app --example wf_prod_probe` (see [TESTING.md](TESTING.md) §10). Module test harness: [tools/module-test/README.md](../tools/module-test/README.md).

Optional tools on the machines you manage: an SSH server, scrcpy-compatible Android devices, x11vnc for remote desktop, and the Flutter SDK for the Flutter build-and-deploy workflow node.

## Building a release (Windows)

The desktop app is `apps/senvakara` (native Slint UI, ADR-023). A release is built by `.github/workflows/release.yml`:

1. Bump `version` in `Cargo.toml` (workspace) and commit the updated `Cargo.lock` (the workflow refuses a lock file that is out of step).
2. `node tools/licenses/gen-notices.mjs` — regenerate `apps/senvakara/resources/THIRD_PARTY_NOTICES.md` (QA-04).
3. Add the version to [CHANGELOG.md](CHANGELOG.md).
4. Push a tag `vX.Y.Z` that matches the workspace version. The workflow builds `senvakara_<version>_x64-setup.exe` (NSIS, per-user, no admin) and `senvakara_<version>_x64-portable.zip` and publishes them as a GitHub Release. Running the workflow by hand gives the same files as a build artifact only.

To build the same files locally:

1. `cargo build --release -p senvakara` — about 9 minutes the first time (LTO).
2. `node tools/build/rdp-helper.mjs --release` — the embedded Remote Desktop helper (ADR-041): runs `cargo build --release --locked --manifest-path rdp-helper/Cargo.toml` (`rdp-helper/target/release/senvakara-rdp.exe`, which the packager reads) and copies the result next to `target/release/senvakara.exe`. Without `--release` it does the same for a debug build. The installer and the portable zip carry it next to `senvakara.exe`; without it "Open here" on a Remote Desktop host says the helper is missing, and the packager leaves a file it cannot find out without an error.
3. `cd apps/senvakara && cargo packager --release` — needs `cargo install cargo-packager --locked` once; produces `target/release/bundle/senvakara_<version>_x64-setup.exe`.
4. `node tools/bench/measure.mjs target/release/senvakara.exe --idle 300 --runs 3` — record results in `TESTING.md` §6 (QA-03). Close the app first: only one instance can run per data folder.

The installer is not code-signed; Windows SmartScreen may show "Windows protected your PC" until it is signed with a code-signing certificate.

## Documentation rules

- Product intent: `PRD.md`; system boundaries: `ARCHITECTURE.md`; protocols: `API.md`; schema: `DATABASE.md`.
- Mark uncertain technology choices as **candidate / pending PoC**; don't imply they are already implemented.
- See `AGENTS.md` before editing code or requirements.
- Use `DECISIONS.md` for nontrivial technical choices and `CHANGELOG.md` for user-visible changes.

## Naming and licensing

**Senvakara** is a working project name; trademark and domain checks remain open. The project is licensed under Apache-2.0 (see [LICENSE](../LICENSE)); third-party notices are generated into `apps/senvakara/resources/THIRD_PARTY_NOTICES.md`.
