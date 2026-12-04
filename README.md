<div align="center">

<img src="docs/assets/banner.svg" alt="Senvakara: one application, every device, unified control" width="100%">

<p>
  <a href="https://github.com/mycoderisyad/senvakara/actions/workflows/ci.yml"><img src="https://github.com/mycoderisyad/senvakara/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/mycoderisyad/senvakara/releases/latest"><img src="https://img.shields.io/github/v/release/mycoderisyad/senvakara?label=release" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/platform-Windows%20x64-0078D4" alt="Platform: Windows x64">
  <img src="https://img.shields.io/badge/rust-1.100-orange" alt="Rust 1.100">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/mycoderisyad/senvakara" alt="License: Apache-2.0"></a>
</p>

<p>
  <a href="https://github.com/mycoderisyad/senvakara/releases/latest">Download</a> ·
  <a href="docs/README.md">Documentation</a> ·
  <a href="docs/CHANGELOG.md">Changelog</a> ·
  <a href="docs/ROADMAP.md">Roadmap</a>
</p>

</div>

Senvakara is a local-first control center for Windows. One window replaces the terminal app, the SFTP client, the VNC viewer, scrcpy and `adb` on several machines: local shells and WSL, remote Linux hosts, and Android phones plugged into any of them. Native Slint UI, Rust core, no account, no cloud service.

## Features

- **Terminals**: PowerShell, WSL and SSH in tabs, with tmux reattach.
- **Files**: SFTP, Android push and pull, and transfers from a host straight to a phone.
- **Android on any host**: a phone on Windows USB, on a Linux host's USB or on Wi-Fi debugging is one device list. Shell, apps, logcat, screenshots and screen mirroring with input.
- **Remote desktop**: VNC over an SSH tunnel (X11 hosts).
- **Host metrics**: CPU, memory, disk and network of Linux hosts, read over SSH.
- **Workflows**: a canvas of hosts, devices and steps. 53 bundled modules set up servers (hardening, Docker, databases, web servers, monitoring, deploy from GitHub) on Debian and Ubuntu, with a subset for Fedora and the RHEL family. Dry run, preflight checks, run history.
- **Workspaces**: saved layouts of sessions.
- **Secrets** stay in Windows Credential Manager; nothing listens on a public interface.

## Install

Download the installer (`senvakara_<version>_x64-setup.exe`) or the portable zip from [Releases](https://github.com/mycoderisyad/senvakara/releases/latest). The installer is per-user and needs no admin rights. It is not code-signed yet, so Windows SmartScreen may warn on first run.

Android features use your own `adb` (Android platform-tools); it is not bundled.

## Build from source

Requires Rust 1.100 with the MSVC build tools.

```powershell
cargo run -p senvakara
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Release steps, prerequisites and the repository layout are in [docs/README.md](docs/README.md).

## Documentation

| | |
|---|---|
| [docs/README.md](docs/README.md) | Overview, status, repository layout, building a release |
| [ARCHITECTURE.md](docs/ARCHITECTURE.md) | System boundaries and data flows |
| [SECURITY.md](docs/SECURITY.md) | Threat model and credential handling |
| [DECISIONS.md](docs/DECISIONS.md) | Architecture decision records |
| [TESTING.md](docs/TESTING.md) | Test matrix, benchmarks, findings on real hardware |

## Contributing

Issues and pull requests are welcome. Read [docs/AGENTS.md](docs/AGENTS.md) for the working rules (they apply to people as well as coding agents), keep a change to one concern, and run the three commands above plus `cargo fmt --all --check` before you open a pull request.

## Star history

<a href="https://www.star-history.com/#mycoderisyad/senvakara&Date">
  <img src="https://api.star-history.com/svg?repos=mycoderisyad/senvakara&type=Date" alt="Star history chart" width="640">
</a>

## License

[Apache-2.0](LICENSE). Third-party notices are in [apps/senvakara/resources/THIRD_PARTY_NOTICES.md](apps/senvakara/resources/THIRD_PARTY_NOTICES.md).
