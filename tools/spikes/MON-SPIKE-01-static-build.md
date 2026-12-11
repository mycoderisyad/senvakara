# MON-SPIKE-01 — Static agent builds for x86_64 and aarch64 Linux

> The throw-away code of this spike (`tools/spikes/mon-NN-*`) was removed from the tree on 2026-12-11 to keep the repository clean. Paths below that point into it are in git history at commit `5bbeb79`. The Sentry envelope fixtures moved to `tools/test-fixtures/sentry-envelopes/`.

Date: 2026-12-11. Branch `feat/monitoring-0`. Spike crate: `tools/spikes/mon-01-static/` (own empty `[workspace]`, not a member). Workflow: `.github/workflows/mon-spike-01.yml`.

Question (`docs/MONITORING.md` section 12, `docs/TASKS.md:354`): can one static Linux binary with bundled SQLite be built for `x86_64` and `aarch64`, from CI and from a Windows PC without Docker or WSL, how big is it, and where does the agent crate live?

**Result: go.** Built from Windows and in CI for both targets; the CI binaries ran in containers of Debian 12 and 13, Ubuntu 22.04 and 24.04, Fedora 45 and Rocky Linux 9 on both architectures (section "CI").

## Versions

| Item | Version | Source |
|---|---|---|
| rustc / cargo (host, Windows 11) | 1.100.0 (`0ef1bc386 2026-11-09`) / 1.100.0 | `rustc --version`, `cargo --version`; same pin as `ci.yml` |
| Rust targets added by `rustup target add` | `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` | done once, the only change outside the spike folder |
| Zig (portable zip, unpacked into `.tools/`) | 0.17.1 (`zig version`) | https://ziglang.org/download/index.json, `x86_64-windows` entry; downloaded zip SHA-256 `b03f477a1943673e02aca0f570e8030dffd536ce1f45cbc4d3326ec31159562e` equals the index value |
| cargo-zigbuild | 0.24.1 (`cargo install --locked --root .tools`) | `Installed package cargo-zigbuild v0.24.1`; its README says MSRV 1.88 (Context7 `/rust-cross/cargo-zigbuild`) |
| rusqlite / libsqlite3-sys | 0.43.0 / 0.40.0, feature `bundled` | `tools/spikes/mon-01-static/Cargo.lock`; identical to the root `Cargo.lock` (`rusqlite` 0.43.0, `libsqlite3-sys` 0.40.0) and `crates/storage/Cargo.toml:10` |
| SQLite inside the binary | 3.54.1 | printed by `sqlite_version()` |
| WSL used to run the result | Ubuntu-24.04, kernel `6.6.87.2-microsoft-standard-WSL2` | `wsl -l -v`, program output; nothing installed or changed in the distro |

## The spike crate

`src/main.rs` (Linux only; other OSes print a message and exit 2) prints the target triple (from `build.rs`, which forwards `TARGET`), `std::env::consts::ARCH`, `uname` data read from `/proc/sys/kernel/{ostype,hostname,osrelease,version}` (no libc call), opens a database file in a per-process temp dir, runs `PRAGMA journal_mode=WAL`, creates a table, inserts, selects, prints `sqlite_version()`, binds a Unix socket, connects to it, accepts, removes the socket file and checks it is gone. Any error prints `FAIL: ...` and exits 1; success prints `OK`. Feature `sqlite` (default) switches rusqlite on, so `--no-default-features` gives the same program without SQLite for the size comparison. Only dependency: `rusqlite`.

## Local build from Windows without Docker

### Route (a): cargo-zigbuild with a portable Zig — works

Setup (everything inside `tools/spikes/mon-01-static/.tools/`, ignored by `.gitignore`; no PATH change outside the shell session):

```bash
cd tools/spikes/mon-01-static
export CARGO_TARGET_DIR=D:/LAIN-LAIN/code/senvakara/target/mon-spikes CARGO_INCREMENTAL=0
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
curl -sSL -o .tools/zig.zip https://ziglang.org/download/0.17.1/zig-x86_64-windows-0.17.1.zip
(cd .tools && unzip -q zig.zip && rm zig.zip)
cargo install cargo-zigbuild --root "$PWD/.tools" --locked          # 1 min 23 s here
cargo generate-lockfile                                             # once; Cargo.lock is committed
T="$PWD/.tools"
export PATH="$T/bin:$T/zig-x86_64-windows-0.17.1:$PATH" ZIG_GLOBAL_CACHE_DIR="$T/zig-cache" CARGO_ZIGBUILD_CACHE_DIR="$T/zb-cache"
cargo zigbuild --release --locked --target x86_64-unknown-linux-musl     # 2 min 21 s cold
cargo zigbuild --release --locked --target aarch64-unknown-linux-musl    # 2 min 03 s cold
```

`ZIG_GLOBAL_CACHE_DIR` and `CARGO_ZIGBUILD_CACHE_DIR` keep Zig's cache (otherwise under the user profile on C:) inside `.tools/`; `CARGO_ZIGBUILD_ZIG_PATH` is not needed because `zig.exe` is on `PATH` (README, Context7). A rebuild after a change of one source file took 6 to 10 s. Disk used by `.tools/` after both builds: 595 MB (Zig 100 MB zip unpacked, caches, cargo-zigbuild).

Both builds succeeded on the first try, no extra flags. cargo-zigbuild sets `CC_<target>`, `CARGO_TARGET_<T>_LINKER`, `AR`/`RANLIB` itself (README table, `src/zig/cargo_env.rs:42`, via Context7), which is exactly the part route (b) has to do by hand.

Files (copied to `out/`, ignored): `out/mon-01-static-x86_64` 2,153,304 bytes, SHA-256 `167fc79b158748fc0d58395046ec4c1033db1a5ac4207f0e1b942fec49ec2aae`; `out/mon-01-static-aarch64` 2,084,128 bytes, SHA-256 `c3b75c7a0fe136eb3eb0b96db3e2d67222b75b3041add90b49d0c26acc39c1dc`.

### Route (b): plain rustup targets + `rust-lld` + `zig cc` as C compiler — works, with two fixes

No C compiler for Linux exists on this PC (`which clang gcc zig cl`: none on PATH), so route (b) still needs Zig, only as `zig cc`; the Rust side uses rustc's own `rust-lld.exe` from the toolchain (`<sysroot>/lib/rustlib/x86_64-pc-windows-msvc/bin/`) and the musl start files and `libc.a` that `rustup target add` installs under `lib/rustlib/<target>/lib/self-contained/` (listed, not read). Wrapper per target, `.tools/zcc-<arch>.cmd` (one line, created by hand): `@"%~dp0zig-x86_64-windows-0.17.1\zig.exe" cc -target <arch>-linux-musl %*`.

Attempt 1, `CC_x86_64_unknown_linux_musl=<wrapper>` and `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=<rust-lld.exe>`: **fails** compiling `sqlite3.c`:

```
cargo:warning=error: unable to parse target query 'x86_64-unknown-linux-musl': UnknownOperatingSystem
error occurred in cc-rs: command did not execute successfully ... "--target=x86_64-unknown-linux-musl" ... "-c" "sqlite3/sqlite3.c"
```

Cause: `cc-rs` passes the Rust triple as `--target=`, which Zig does not parse. Fix: `CRATE_CC_NO_DEFAULTS=1` (cc-rs then adds no target flag; the wrapper supplies it).

Attempt 2 (adds that variable, `AR_<target>="zig.exe ar"`): C compiles, **link fails** with many errors like

```
rust-lld: error: relocation R_X86_64_64 cannot be used against local symbol; recompile with -fPIC
>>> referenced by sqlite3.c:25459 ... 8017ddc1302f104c-sqlite3.o:(sqlite3_status64)
```

Cause: without cc-rs defaults there is no `-fPIC`, and rustc links the musl binary position independent (static-pie). Fix: `CFLAGS_<target>="-fPIC -O2"`.

Attempt 3 builds. Complete recipe for x86_64 (aarch64 identical with `aarch64` in each name):

```bash
export CARGO_TARGET_DIR=D:/LAIN-LAIN/code/senvakara/target/mon-spikes/route-b CARGO_INCREMENTAL=0
export ZIG_GLOBAL_CACHE_DIR="$T/zig-cache" CRATE_CC_NO_DEFAULTS=1
export CC_x86_64_unknown_linux_musl="$T/zcc-x86_64.cmd" AR_x86_64_unknown_linux_musl="$T/zig-x86_64-windows-0.17.1/zig.exe ar"
export CFLAGS_x86_64_unknown_linux_musl="-fPIC -O2"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER="$(rustc --print sysroot)/lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe"
cargo build --release --locked --target x86_64-unknown-linux-musl     # 3 min 54 s (the failed attempts' time is not included)
```

Result: x86_64 2,247,904 bytes (static-pie, `DYN` with a `PT_DYNAMIC` that has no `DT_NEEDED`), aarch64 2,110,040 bytes (`EXEC`); both pass the static check below; the x86_64 one printed `OK` in WSL. Differences to route (a): bigger by 94,600 bytes (x86_64; position-independent output and `-O2` C), more moving parts, and the aarch64 `CFLAGS` need the same fix. It proves rustc's own linker is enough and Zig is only needed as C compiler; it does not remove the Zig dependency, so it has no advantage over (a).

### Route (c): WSL

Not used to build. WSL only ran the finished x86_64 binaries.

## Static proof

`readelf` and `file` do not exist on this Windows PC, so `check_static.py` (in the spike folder, 30 lines, `python -I check_static.py FILE...`) reads the ELF program headers and dynamic section: reports machine, type, `PT_INTERP`, `PT_DYNAMIC`, and the count of `DT_NEEDED` entries; exits 1 if there is an interpreter or any needed library.

```
out/mon-01-static-x86_64: machine=x86-64  type=EXEC PT_INTERP=None PT_DYNAMIC=no DT_NEEDED=0
out/mon-01-static-aarch64: machine=aarch64 type=EXEC PT_INTERP=None PT_DYNAMIC=no DT_NEEDED=0
```

So both are non-PIE static executables, no dynamic section at all. The CI workflow repeats the check with `file`, `readelf -lW` and `readelf -d`.

## Run in WSL (x86_64 only)

```powershell
wsl -d Ubuntu-24.04 -- /mnt/d/LAIN-LAIN/code/senvakara/tools/spikes/mon-01-static/out/mon-01-static-x86_64
```

(From Git Bash the path is rewritten to `C:/Program Files/Git/mnt/...`; use PowerShell or `MSYS_NO_PATHCONV=1`.) Output, exit code 0 (the machine name line is left out here on purpose):

```
target: x86_64-unknown-linux-musl
arch (std): x86_64
uname sysname: Linux
uname release: 6.6.87.2-microsoft-standard-WSL2
uname version: #1 SMP PREEMPT_DYNAMIC Thu Jun  5 18:30:46 UTC 2025
sqlite_version: 3.54.1
sqlite row: cpu 0.5
unix socket: bound, connected, accepted, removed
OK
```

The route (b) x86_64 binary printed the same. The `aarch64` file fails in WSL with `Exec format error`, as expected; it can only run in CI.

## Size

Measured with `size.sh` (route a, `x86_64-unknown-linux-musl`, profile settings through `CARGO_PROFILE_RELEASE_*` environment variables, size from `stat -c %s` of the binary). Stripped means `strip = true` in the profile. Default for all rows not named: opt-level 3, `lto = false`, `codegen-units = 16`, `panic = "unwind"`.

| Profile | Bytes (with rusqlite) | Bytes (no rusqlite) | SQLite part |
|---|---:|---:|---:|
| default release, not stripped | 15,509,512 | not measured | n/a |
| A: default, `strip = true` | 2,153,304 | 399,760 | 1,753,544 |
| B: A + `lto = true` (fat) only | 2,104,912 | not measured | |
| C: A + `codegen-units = 1` only | 2,143,960 | not measured | |
| D: A + `panic = "abort"` only | 2,143,968 | not measured | |
| E: `opt-level = "s"` | 1,648,216 | not measured | |
| F: `opt-level = "z"` | 1,649,752 | not measured | |
| G: opt 3 + fat LTO + cgu 1 + abort | 2,090,576 | 352,528 | 1,738,048 |
| H: opt `s` + fat LTO + cgu 1 + abort | 1,575,376 | 344,960 | 1,230,416 |
| I: opt `z` + fat LTO + cgu 1 + abort | 1,572,432 | 344,464 | 1,227,968 |

Reading: bundled SQLite costs about 1.2 to 1.75 MB (the C code is compiled with the profile's `opt-level`, so `s`/`z` shrink it by about 0.5 MB); the Rust side of this hello is only about 0.35 to 0.4 MB. LTO, codegen units and `panic = "abort"` each save under 50 KB here because there is almost no Rust code; they will matter more once an async runtime is added, which this spike did not measure. `opt-level = "z"` was not smaller than `"s"` for the C code (F is 1,536 bytes larger than E). Whatever profile the agent uses, the two binaries add about 3.2 to 4.3 MB to the desktop if embedded. Build times of the matrix are not recorded (the machine was shared).

## Reproducibility, local evidence

Method: `repro.sh`. Same source, same machine, route (a), x86_64, profile A.

| Build | SHA-256 |
|---|---|
| first (`out/`, target dir `mon-spikes`) | `167fc79b...ec2aae` |
| other `CARGO_TARGET_DIR`, from scratch | `167fc79b...ec2aae` (identical) |
| same dir, target-triple folder deleted, rebuilt | `167fc79b...ec2aae` (identical) |

Identical, but one thing breaks it across machines: the binary embeds the builder's paths. `grep -a` found `C:\Users\<name>\.cargo\registry\src\index.crates.io-...\rusqlite-0.43.0\src\lib.rs` and similar for `libsqlite3-sys` (panic locations), and `/rustc/<commit>` paths. With `RUSTFLAGS="--remap-path-prefix=<CARGO_HOME>=/cargo --remap-path-prefix=<RUSTUP_HOME>=/rustup --remap-path-prefix=<spike dir>=/src"` the user name no longer occurs in the binary (0 matches; with only the first and last prefix one path under `.rustup\toolchains` remained, so all three are needed). Size with remapping: 2,153,176 bytes (128 less). Cross-machine identity was not tested here; the workflow tests it with two different directories on the runner.

## CI

Run on 2026-12-11, read by the orchestrator from the job logs: <https://github.com/mycoderisyad/senvakara/actions/runs/48746992327> (commit after `89685c3`; all 14 jobs green).

- **First run failed** (run 48746537055) in the step "Tool versions": `cargo zigbuild --version` is not a valid call (`error: unexpected argument '--version' found`). Replaced by `cargo install --list`. Nothing else needed a change: the `targets:` input of the toolchain action and the arm64 images of `debian:13` and `rockylinux:9` work.
- **Build jobs**, both on `ubuntu-latest`, rustc 1.100.0, Zig 0.17.1, cargo-zigbuild 0.24.1:

| Target | Bytes | SHA-256 |
|---|---:|---|
| `x86_64-unknown-linux-musl` | 2,153,176 | `636ff9c1811ee491d196c7bf6d7afcf890469602b6aea2f86204a040fbc072d4` |
| `aarch64-unknown-linux-musl` | 2,084,000 | `bfbd2d936995e49041a6b36301b1765b12458334a6d056d9a67620da457c4bba` |

  Both differ from the Windows builds above (2,153,304 and 2,084,128 bytes): 128 bytes each, the length of the embedded builder paths, as the local remapping test predicted.
- **Verify static linking** (`file`, `readelf`, `check_static.py`): passed for both targets.
- **Run matrix**, 12 of 12 passed: `x86_64` on `ubuntu-latest` and `aarch64` on `ubuntu-24.04-arm`, each in `debian:12`, `debian:13` (trixie), `ubuntu:22.04`, `ubuntu:24.04`, `fedora:latest` (Fedora 45) and `rockylinux:9`. Every run printed `sqlite_version: 3.54.1`, the inserted row, `unix socket: bound, connected, accepted, removed` and `OK`. These are containers: the userland is the distribution's, the kernel is the runner's (`7.0.0-1020-azure`). A static binary uses nothing of the userland, so this mostly proves the binary needs no file of the distribution; it does not exercise each distribution's own kernel.
- **Reproducibility, same path, clean target:** IDENTICAL for both targets.
- **Reproducibility, remapped paths, two different directories on one runner:** IDENTICAL for both targets, 0 runner paths left in the binary.
- **Not shown by this run:** that a Windows build and a Linux build with the remap flags are bit-identical. They come from different hosts of the same compiler, and the two were never compared. Until that is checked, the hash compiled into the desktop must be the hash of the CI-built files, and a developer's own build is for testing only.

### What the workflow does and why this route

- Trigger: `push` to `feat/monitoring-0` limited to the spike folder and the workflow file, plus `workflow_dispatch`; `permissions: contents: read`; toolchain `dtolnay/rust-toolchain@master` with `toolchain: 1.100.0` and `targets:` (same action and pin as `ci.yml`/`release.yml`), `actions/checkout@v4`, `Swatinem/rust-cache@v2`, `actions/upload-artifact@v4` / `download-artifact@v4` (v4 is what `release.yml` uses for upload; download v4 is the matching major, not used elsewhere in the repo).
- Build job: both targets on `ubuntu-latest` with **cargo-zigbuild + Zig 0.17.1** (Zig tarball downloaded from ziglang.org and checked against the SHA-256 `3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a` from the download index; cargo-zigbuild 0.24.1 `--locked`). Reason: it is the route proven here on Windows, so CI and a developer PC use the same commands and the same compiler; one route for both architectures with no `gcc-aarch64-linux-gnu` or `musl-tools` package pinned to the runner image, whose versions change with the image. Not chosen: `musl-tools` + cross gcc (two different toolchains, distro-dependent), and a native `ubuntu-24.04-arm` build (would make the aarch64 binary come from a different route than the one developers can run). The arm runner is still used, but to run the aarch64 binary.
- Steps, one concern each, `set -euxo pipefail`: Install Zig, Install cargo-zigbuild, Tool versions, Build, Size and SHA-256 (also to the job summary), Verify static linking (`file`, `readelf -lW` without INTERP, `readelf -d` without NEEDED, plus `check_static.py`), Run on the runner (x86_64), upload artifact, Rebuild from clean + Compare (reports `IDENTICAL`/`DIFFERENT` in the summary, never fails the job), and the remapped two-directory rebuild (also report only).
- Run job: downloads the artifact, restores the executable bit, checks `SHA256SUMS`, then `docker run` of the binary in each image with the directory mounted read-only. `ubuntu-24.04-arm` is a standard runner label, free and unlimited for public repositories (https://docs.github.com/en/actions/reference/runners/github-hosted-runners); the arm runners do not work in private repositories before 2026-01-28 (GitHub community announcement 185840), so this matters only if the repo goes private.

## Layout and shipping

### (i) Where the agent crate lives

**Recommendation: a member of the root workspace, `apps/senvakara-agent`**, as `docs/MONITORING.md` section 5 already sketches, with the Linux-only code gated by `cfg`.

Reasons tied to this repo:

- The reason `rdp-helper/` has its own workspace does not apply. ADR-041 (`docs/DECISIONS.md:62`) split it off because IronRDP pins pre-release `picky`, `pkcs1` and `rsa` versions that conflict with `russh`. The agent needs `rusqlite` 0.43 `bundled` (resolves to the same `libsqlite3-sys` 0.40.0 as `crates/storage`, checked in both lock files) and `monitor-core`, which is pure.
- One `Cargo.lock` means one `rusqlite`/SQLite for the desktop and the agent, one `cargo metadata --locked` check in `release.yml`, one place for the licence audit (`tools/licenses`), and `monitor-core` parsers are tested in the same `cargo test` for both consumers. An own workspace would need `monitor-core = { path = "../crates/monitor-core" }` plus a second lock to keep in step by hand.
- The Windows CI problem is solvable: `ci.yml` runs `cargo clippy --locked --workspace --all-targets -D warnings` and `cargo test --locked --workspace` on `windows-latest`, so the agent crate must compile there. `default-members` does not help, because both commands use `--workspace`. Needed: `#![cfg(target_os = "linux")]`-style gating so `main` is a stub on other OSes (as the spike does), and Linux-only dependencies under `[target.'cfg(target_os = "linux")'.dependencies]` so Windows does not compile them. Add `apps/senvakara-agent` to `members` (or `apps/*`; `crates/*` would not match it).
- The agent's own tests (Unix socket, `/proc` parsers against fixtures) cannot run on Windows CI. Add one `ubuntu-latest` job running `cargo clippy` and `cargo test` for `-p senvakara-agent -p monitor-core` natively (gnu host target, no zig), and a `zigbuild` musl build job like this spike's. Do not run `cargo build --workspace --target ...-musl`: it would try to build the Slint desktop for Linux; always `-p senvakara-agent`.
- Costs of the member option: the agent inherits the root `[profile.release]` (`lto = true`, `opt-level = 3`, `panic = "unwind"`, `strip = true`, `Cargo.toml` root) because profiles apply only at the workspace root; in this spike the difference between profile A (what the root profile roughly is) and G is 62,728 bytes, so it is acceptable, and `panic = "unwind"` is wanted anyway (a panic in one collector must not stop the agent; the comment in the root file gives the same reason for the app). If a different profile is ever needed, `[profile.release.package.senvakara-agent]` can change `opt-level` but not `panic` or `lto`. Version: `version.workspace = true` makes the agent follow the app version; the wire protocol keeps its own number (MONITORING.md section 5.1), so the module can say "update available" from the hash/version of the shipped binary.
- Fallback: if a dependency conflict like IronRDP's ever appears, moving the crate to its own workspace later costs one `exclude` line and a path dependency, because the crate does not depend on the desktop.

### (ii) How `release.yml` gets the two Linux binaries into the Windows package (described, not implemented)

1. New job `agent` in `release.yml`: `ubuntu-latest`, matrix of the two musl targets, the steps of this spike (pinned Zig, cargo-zigbuild, `cargo zigbuild --release --locked -p senvakara-agent --target ...`, `RUSTFLAGS` with the three `--remap-path-prefix` flags), a `SHA256SUMS` file, `upload-artifact` `agent-x86_64` and `agent-aarch64`.
2. Job `windows` gets `needs: agent` and a `download-artifact` step that puts both files into a folder outside `target/` and ignored by git, for example `agent-dist/`, before `cargo build --release --locked -p senvakara`. The two jobs stay in one workflow so one tag run produces one consistent set; the hash is computed from the exact files in that run.
3. In the desktop side, a `build.rs` (in `crates/app` or a tiny crate) reads `SENVAKARA_AGENT_DIR` (default `agent-dist/` at the repo root), and when both files exist it writes into `OUT_DIR` a Rust file with `include_bytes!` for each and `const AGENT_SHA256_X86_64`/`_AARCH64` computed at build time (a `sha2` build-dependency, or hashing the bytes at run time as `crates/adapters-scrcpy/src/lib.rs:27-56` does for `scrcpy-server`, with `rerun-if-changed`). `include_bytes!` fits the repo: the scrcpy server is embedded and verified that way (`crates/adapters-scrcpy/src/lib.rs:36`), whereas `senvakara-rdp.exe` is a file beside the exe that the packager silently skips when missing (`apps/senvakara/Cargo.toml:55-57`, and the explicit `test -f` in `release.yml`). For the agent the hash must be known at desktop compile time, which favours embedding: no missing-file case after the build and nothing for the installer to copy. Cost: about 4.2 MB more in `senvakara.exe` with the 2.1 MB hello; the real agent will be bigger.
4. Absent binaries (any developer build on Windows, and `ci.yml`): `build.rs` emits a `cargo:warning`, generates empty slices and `AGENT_BUNDLED = false`, and `monitoring.agent` reports "this build has no agent binary" instead of installing; unit tests of the module use a tiny fixture file with a known hash. `ci.yml` keeps building without any binary. `release.yml` sets `SENVAKARA_REQUIRE_AGENT=1`, which turns the missing-file case into a build error, so a release cannot ship without agents (the same intent as the `test -f` check for the RDP helper).
5. Release assets: attach the two agent files and `SHA256SUMS` to the GitHub release next to the zip and installer, so a reviewer can hash-check what is embedded (MONITORING.md section 10: "release builds reproducibly from CI"). Reproducible builds need the remap flags above and a pinned Zig; nothing else was found to differ, and two directories on one CI runner gave identical files; Windows against Linux was not compared.

### (iii) A developer on Windows without Docker

- Most work does not need the agent: phases 1 to 4 of MONITORING.md are agentless, and a desktop build without binaries works (step 4 above). Agent logic is tested natively on Linux or in WSL by `cargo test`, not from the cross-built binary.
- To get binaries, two ways, in order of preference:
  1. **Fetch** the two files and `SHA256SUMS` of the latest release or a chosen CI run (`gh release download` / `gh run download`), verify with `sha256sum -c`, put them in `agent-dist/`. Seconds, no toolchain; the trust anchor is the CI run.
  2. **Build** with the route proven here: a script `tools/build/agent.mjs` in the style of `tools/build/rdp-helper.mjs` that downloads the pinned Zig zip into `.tools/` and checks its SHA-256, runs `cargo install cargo-zigbuild --version 0.24.1 --locked --root .tools`, `rustup target add` for the two targets, then the `cargo zigbuild` command of section "Local build" for `-p senvakara-agent`, and copies into `agent-dist/`. Measured cost here: about 2 minutes per target cold, 6 to 10 s warm, 595 MB in `.tools/`. The result is bit-identical to CI only with the remap flags, same Zig and same rustc; the script prints the SHA-256 and the developer compares it with the CI value when that matters.

## Decision (recommended)

1. Build the agent with `cargo-zigbuild` and a pinned Zig (0.17.1, version and SHA-256 recorded), for `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, in CI on `ubuntu-latest` and on a Windows PC alike; no Docker, no WSL.
2. Layout: `apps/senvakara-agent` as a member of the root workspace with `cfg` gating for non-Linux hosts, plus a native Linux CI job for clippy and tests.
3. Ship: `release.yml` job `agent` before the `windows` job, artifacts passed with `download-artifact`, embedded with `include_bytes!` and SHA-256 compiled in by a `build.rs`; empty-bundle fallback for local builds, hard error in release.
4. Release builds use `--remap-path-prefix` for `CARGO_HOME`, `RUSTUP_HOME` and the checkout.
5. Profile: keep the root release profile (`lto`, `opt-level = 3`, `unwind`) until the real agent exists, then measure with the runtime in MON-SPIKE-07; `opt-level = "s"` saves about 0.5 MB of the 2.1 MB, mostly in the C code, and can be applied per package.

The CI section is filled in and green, so the build part of ADR-044 is settled.

## Not checked here

- A run on each distribution's own kernel and on real aarch64 hardware outside GitHub's runner (CI used containers on the runner's kernel), AlmaLinux and RHEL themselves, and whether a Windows build equals the CI build bit for bit with the remap flags.
- Which musl version Zig 0.17.1 bundles, and behaviour that differs from glibc in a long-running agent: name resolution without NSS (`/etc/resolv.conf` only, relevant to the hub's DNS and HTTP checks), `malloc` performance under threads, and memory use. MON-SPIKE-07 should measure memory and CPU with the real runtime on a 1 vCPU / 1 GB host.
- Size with an async runtime, `serde`, TLS or the hub code; only SQLite was costed.
- Whether the binary runs under the planned systemd sandbox directives (MON-SPIKE-03) and from a `noexec` temp dir.
- Zig as a long-term dependency: it is pre-1.0 and the bumps between minor versions are not tracked here; the pin and SHA-256 protect builds, not a future upgrade.
- A Windows ARM64 host, a Windows PC with a non-default Rust install, and a PC with no `rustup` (only an `x86_64-pc-windows-msvc` host was used).
- The Authenticode/AV behaviour of the embedded ELF files in `senvakara.exe` and the installer; the packager path with the embedded bytes was not run.
- The spike did not touch `crates/`, `apps/`, `docs/` or any other workflow.
