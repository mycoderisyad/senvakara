# Contributing to Senvakara

Thanks for taking the time. Bug reports, fixes, new workflow modules, documentation and test reports on hardware we do not own are all useful.

By taking part you agree to the [code of conduct](CODE_OF_CONDUCT.md). Contributions are licensed under [Apache-2.0](LICENSE), the license of the project.

## Ways to help

- **Report a bug.** Open an [issue](https://github.com/mycoderisyad/senvakara/issues/new/choose) with the version, what you did, what you expected and what happened. Remove host names, addresses, user names and anything secret from logs and screenshots first.
- **Suggest a feature.** Describe the problem before the solution. [docs/ROADMAP.md](docs/ROADMAP.md) and [docs/PRD.md](docs/PRD.md) show what is planned and what is out of scope.
- **Test on your setup.** A report such as "screen mirroring works on phone X, Android Y" or "module Z fails on Debian 13" is a real contribution.
- **Write a workflow module.** A module is a folder of small bash scripts plus a manifest; see [crates/workflow/modules/README.md](crates/workflow/modules/README.md). This is the easiest place to start and needs no Rust.
- **Fix something.** Small, focused pull requests are reviewed fastest. For a larger change, open an issue first so the approach is agreed before you write the code.

Security problems do not go in a public issue: see [docs/SECURITY.md](docs/SECURITY.md#9-incident-and-vulnerability-handling).

## Setup

Senvakara builds on Windows x64.

- Rust 1.100 with the MSVC build tools (the version is pinned; CI uses the same one).
- For Android features: your own Android platform-tools (`adb`). It is not bundled.
- Node.js only if you run the scripts in `tools/bench` or `tools/licenses`.

```powershell
git clone https://github.com/mycoderisyad/senvakara.git
cd senvakara
cargo run -p senvakara
```

To try things without touching your real hosts and workspaces, point the app at a scratch data folder:

```powershell
$env:SENVAKARA_DATA_DIR = "$env:TEMP\senvakara-dev"; cargo run -p senvakara
```

The repository layout is described in [docs/README.md](docs/README.md#repository-layout), the system in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Before you open a pull request

Run the same checks as CI:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Changes to workflow modules are also covered by the container harness in [tools/module-test](tools/module-test/README.md).

Then check the change against this list:

- **One concern per pull request.** No unrelated refactors or formatting changes.
- **Tests** for new behavior and for the failure paths (host offline, disconnect, cancel, wrong device).
- **Say what you tested and what you could not.** Much of Senvakara talks to real hardware; "not tested on a physical phone" is a fine thing to write.
- **Docs follow the code.** A user-visible change gets a line in [docs/CHANGELOG.md](docs/CHANGELOG.md); an architectural choice gets an entry in [docs/DECISIONS.md](docs/DECISIONS.md).
- **No secrets.** No passwords, keys, tokens or raw logcat in code, tests, logs or screenshots.

## Code rules

The working rules are in [docs/AGENTS.md](docs/AGENTS.md). They were written for coding agents and apply to people in the same way. The short version:

- Rust style, module layout, error handling and comments: [.claude/skills/rust-guidelines/SKILL.md](.claude/skills/rust-guidelines/SKILL.md).
- UI: all state and logic live in Rust; `.slint` files draw view models and forward input. Colours and sizes come from `ui/theme.slint`. See [docs/DESIGN.md](docs/DESIGN.md).
- Nothing blocks the UI thread; long operations are async and can be cancelled.
- Security rules are not negotiable: host keys are always verified, nothing listens on a public interface, secrets stay in Windows Credential Manager, and every Android command is bound to a concrete host and device. See [docs/SECURITY.md](docs/SECURITY.md).
- New dependencies need a reason in the pull request and a license compatible with Apache-2.0.
- Other tools are references for features, never for code. Do not copy or port source, schemas or text from another project into this one, whatever its licence; several monitoring tools the plan names are AGPL-3.0. See [docs/MONITORING.md](docs/MONITORING.md) §11.

## Commits and review

- Commit messages follow the pattern already in the history: `type: summary`, for example `fix: keep the SFTP pane open after a reconnect` (`feat`, `fix`, `docs`, `ci`, `refactor`, `test`).
- Pull requests target `main`. Include your local check results. Maintainers can select
  **Actions → CI** or **Actions → Modules**, choose **Run workflow** and select the branch.
  **Release** builds artifacts on manual runs and publishes on a `v*` tag push.
- The maintainer reviews every pull request. Expect questions; a change to something security-sensitive gets a slower and closer read.

## Questions

Open an issue with the question. There is no chat server or mailing list yet.
