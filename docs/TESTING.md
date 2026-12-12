# Testing Strategy — Senvakara

**Status:** planning. No tests have been executed in this documentation-only package.

## 1. Goals

Verify correctness of device routing across Windows/Fedora, trust/security defaults, failure recovery, actual resource use, and integrated session behavior. Distinguish simulated tests from real hardware end-to-end tests.

## 2. Test layers

- **Unit (Rust/TS):** routing selection, status reducers, path validation, credential redaction, state machines, request parsing.
- **Component:** terminals, device cards, settings, actions, progress/cancel/error UI and keyboard navigation.
- **Integration:** SSH/SFTP/agent/ADB adapters with controlled test endpoints; migrations and persistence.
- **Hardware E2E:** actual Windows PC, Fedora PC, at least two Android phones USB-attached on different hosts; third Wireless ADB phone for P1.
- **Security:** unauthorized/expired credentials, forged discovery, wrong-device targeting, exposed ports, malformed messages.
- **Performance:** cold/warm startup, idle CPU/RAM, device monitoring overhead, 1/3 simultaneous video streams, remote terminal latency, transfer throughput.

### 2a. Workflow module harness

The bundled workflow modules (`crates/workflow/modules/`) are tested by a harness in `tools/module-test/`: a static lint, then each module's scripts in fresh systemd containers of Debian 12, Debian 13, Ubuntu 22.04, Ubuntu 24.04, Rocky Linux 9 and Fedora 44 (each module only on the systems its `os` list names; the Rocky and Fedora image is `tools/module-test/images/Dockerfile.rhel`), using the exact files the app uploads, with the script variant the app would pick for that system. How it works, the case file format, the image, what it cannot see and its cost are in `tools/module-test/README.md`; this section only says how to start it.

```sh
tools/module-test/lint.sh
tools/module-test/run.sh --system debian:12 --module database.redis
```

- `lint.sh` needs Linux (or WSL) with shellcheck, or Docker for the pinned shellcheck image. `run.sh` needs Linux with Docker (privileged containers, cgroup v2) and cargo, unless `--scripts-dir` is given.
- On Windows: emit the scripts with cargo (`cargo run -p senvakara-workflow --example module_case -- emit-all tools/module-test/cases target/module-test-out`), then run `wsl -e bash tools/module-test/run.sh ... --scripts-dir target/module-test-out` with `/mnt/<drive>/...` paths. The README has the full form.
- Results go to `target/module-test/` (`logs/`, `summary.md`, `summary.tsv`). Every host module needs a case file in `tools/module-test/cases/<category>/<id>.json`; a skipped step is allowed only with its reason in the case's `notes`.
- Status 2026-11-29: lint passes; the 25 non-Docker modules of the old catalog pass on all four systems and the Docker app modules on Debian 12 and Ubuntu 24.04, on a local WSL2 Docker. The CI workflow has never run on GitHub, and no real VPS was tested (TASKS WF-IMPL-20).
- Status 2026-12-04: the emitter wrote 41 cases for the six systems and `lint.sh --base main` passed every rule except shellcheck (it needs Docker, which the development PC does not have). **Rocky 9 and Fedora 44 run in CI only** (`.github/workflows/modules.yml` matrix: the four Debian and Ubuntu systems, `rocky:9` and `fedora:44`); the images, `run.sh` for those systems and the two new jobs had not run when this was written, and their result is not recorded here. Fedora 44 was instead checked by hand on a real host (section 10).

## 3. Reference hardware matrix

| Setup | Requirement |
|---|---|
| Windows desktop + PowerShell/WSL | MVP P0 |
| Fedora remote on same Wi-Fi/Ethernet LAN | MVP P0 |
| Android A plugged USB into Windows | MVP P0 |
| Android B plugged USB into Fedora | MVP P0 |
| Android C paired via wireless debugging | P1 |
| Fedora running Wayland desktop service | P1 desktop PoC |
| Two identical Android models | P1 identity negative test |
| VPN on a separate network | P2 |

Record actual OS versions, Android APIs, ADB and scrcpy versions, CPU/RAM/GPU and network when testing. Do not assume Android Wireless Debugging works on all versions.

## 4. Critical scenarios

| Test ID | Scenario | Pass criteria |
|---|---|---|
| E2E-01 | Windows local and WSL shell | Distinct interactive tabs, correct input/exit state |
| E2E-02 | SSH Fedora | Verified host identity; interactive PTY; clear failure on bad key |
| E2E-03 | SFTP Fedora | Upload/download content matches; cancellation handled |
| E2E-04 | Android A USB Windows + B USB Fedora | Both shown at same time with correct host and route |
| E2E-05 | ADB command target B | Only B changes/responds; A untouched |
| E2E-06 | Disconnect Fedora USB B | B unavailable; A remains available; no misrouting |
| E2E-07 | Unauthorized Android | Accurate state; no bypass or silent failed commands |
| E2E-08 | Wireless Android C | Pair explicitly, route distinguishable, controlled with authorization |
| E2E-09 | scrcpy multiple devices | Independent streams/input; no cross-device events |
| E2E-10 | Fedora desktop | Compatible RDP/VNC session and input; disconnect isolated |
| E2E-11 | Cross-host Flutter build→install | Correct build host and correct Android target; per-step status |
| E2E-12 | Reopen workspace | Layout restores; nonrecoverable sessions shown correctly |

## 5. Failure / edge cases

- Firewall/client isolation blocks local peers.
- SSH host key changes; reject and require explicit re-trust.
- Agent or ADB version incompatible; show actionable error.
- Two devices with identical model/name; no accidental merge.
- USB unplug/replug changes ADB transport ID.
- Device switches between USB and Wi-Fi.
- Host link lost mid-transfer or APK install; no false success/unsafe replay.
- Flutter SDK absent/misconfigured; explain missing prerequisite.
- RDP desktop unavailable or Wayland backend unsupported; graceful degradation.
- Process child crash / cancel / app close; no orphaned heavy processes.
- Disk full, large directory, huge logcat stream, slow file transfer.

## 6. Performance budgets (aspirational)

| Metric | Planning target | Measurement | Measured v0.1.0 (2026-11-21) |
|---|---|---|---|
| Desktop idle RAM | <150 MB | sum app process tree after 5 min idle, no active sessions | **204 MB private** (453 MB working set) — target **not met**; app code ≈9 MB, the rest is the WebView2 runtime |
| Linux host agent idle RAM | <30 MB | daemon RSS under no active work | n/a — no resident agent (ADR-020) |
| Idle CPU | Near 0% | 5 min average with polling configured | 0.08 % of one core (0.01 % of machine) ✓ |
| Dashboard startup | <2 seconds | cold and warm startup separately | 0.82 s first / 0.53 s warm (p50 0.53 s) ✓ — true cold boot not measured |
| Monitoring | default 5 seconds | sampling overhead and network use | 5 s default; not separately profiled |
| Terminal reconnect | <3 seconds when host reachable | from transient loss; distinguish new session from reattach | ≈3 s LAN, ≈21 s after a network change (heartbeat detection dominates; TESTING §9) |

Numbers are **targets requiring revision after measured baseline**, not an SLA. The idle-RAM target was set before measuring the WebView2 runtime, which alone needs ≈200 MB private memory on the reference PC; a realistic budget for this architecture is ≤250 MB private (proposed, owner to confirm), with Senvakara's own share tracked separately (≈9 MB in v0.1.0). Re-measure with `tools/bench/measure.mjs` for every release. Document hardware/OS/build, multiple runs, p50/p95, total memory including sidecars, and screen session/resource scaling.

## 7. Security validation

- No publicly exposed ADB port, unauthenticated agent or unsecured remote desktop listener by default.
- Private keys/passwords not in logs, SQLite or crash reports.
- Permission denial cannot be bypassed with alternate route.
- Device selector bound to host and verified route, including on reconnect.
- Path traversal, command injection, malformed input and out-of-bounds payload rejected.
- Dependency audit and OSS license/redistribution checklist.

## 8. CI and manual gates

CI candidate: Rust fmt/clippy/tests, TS typecheck/lint/tests, migration test, dependency checks. Separate hardware test pipeline/manual checklist; absence of phone hardware is a **not tested** result, not pass.

GitHub client (WF-IMPL-14, ADR-032): its unit tests run without the network. The one check against real GitHub is manual and needs a real fine-grained token: `cargo run -p senvakara-app --example wf_github_probe`, with `SV_GITHUB_REPO` (`owner/name`) and `SV_GITHUB_TOKEN` set in the environment (never as arguments; the token is not printed), optional `SV_GITHUB_BRANCH` (default `main`) and `SV_GITHUB_ADD_KEY` (a public key line to register read-only; it is the only thing the probe changes, and the key is then removed on GitHub by hand). It prints the repository, the branch's newest commit (asked twice, the second from the ETag cache), the newest Actions run and the deploy keys. Not run yet.

GitHub sign-in (WF-IMPL-18, ADR-032) cannot be automated; its unit tests use a fake credential store and fake GitHub answers. Manual checks, **none done yet** because the GitHub App is not registered: (1) register the App as in GITHUB_APP_SETUP.md; (2) set `SENVAKARA_GITHUB_CLIENT_ID` and start the app; (3) press "Sign in with GitHub", enter the code on github.com/login/device, and see "Signed in as <login>"; (4) install the App on one repository, choose it in the picker, run the node and see the newest commit and CI state; (5) check that Credential Manager holds two new entries and that `github_accounts` holds only references; (6) wait past 8 hours, or force a refresh, and see that a call still works and the entries changed; (7) Sign out and see both entries gone; (8) sign in again, revoke the authorization on GitHub, call, and see "sign in again" (the error name GitHub gives is not documented); (9) a node with a personal token still uses that token.

MVP ships only after `E2E-01` through `E2E-07` pass on reference setup plus security basics. See `ROADMAP.md`.

## 9. PoC findings log

| Date | Task | Environment | Result | Notes |
|---|---|---|---|---|
| 2026-11-21 | POC-03 | Windows 11 Pro 10.0.26300, Rust 1.94.1 (MSVC), `portable-pty` 0.9.0, Windows PowerShell 5.1.26100, WSL 2.5.9 / Ubuntu-24.04 (kernel 6.6.87.2) | PASS | ConPTY emits a cursor-position query (`ESC[6n`) at startup and blocks until answered; xterm.js answers it, headless/test harnesses must reply `ESC[row;colR`. |
| 2026-11-21 | POC-02 | Linux reference host: Fedora Linux 45 (Xfce), kernel 7.3.4-300.fc45.x86_64, OpenSSH server on LAN port 22; client russh 0.65.2 (`ring` backend) | PASS | Wrong pinned fingerprint rejected before auth; ed25519 key auth; interactive PTY with resize (`stty size` → `40 100`). `aws-lc-sys` (russh default) needs NASM on Windows, so `ring` is used. |
| 2026-11-21 | POC-04 | same, russh-sftp 3.0.1 | PASS | 4 MiB round-trip byte-identical (up 2.05 s, down 4.21 s over Wi-Fi LAN, unoptimised debug build, single run); listing works; abandoning a 64 MiB upload after 300 ms leaves the session usable. Throughput not yet benchmarked. |
| 2026-11-21 | POC-05 | Android A: Xiaomi 2201117PG, Android 13 / API 33, USB on Windows (platform-tools 35.0.2). Android B: Redmi 5A, USB on Fedora (`/usr/bin/adb`) | PASS | A and B listed simultaneously; Linux ADB server reached only via SSH local forward `127.0.0.1:<random>` → Fedora `127.0.0.1:5037`; Fedora `ss -ltn` shows 5037 on `127.0.0.1` only; Windows ADB server on `127.0.0.1:5037` only; `-s` scoped `getprop` returns correct model per host; B's serial absent from Windows server; unknown serial fails with "not found" (no fallback). |
| 2026-11-21 | WebCodecs spike (POC-06 prerequisite) | Tauri 2 dev build, WebView2 157.0.4341.60 (Chromium 157) on the Windows reference client | PASS | `VideoDecoder.isConfigSupported` true for H.264 Baseline/Main/High, H.265, VP9, AV1; H.264 encoder also available. Annex-B H.264 encode→decode round trip: 5 chunks → 5 frames. Checked via app Diagnostics view over the WebView2 DevTools port. Other Windows machines may differ (GPU/driver/OS media features); keep a software-decoder fallback. |
| 2026-11-21 | CORE-04 (E2E-01 local part) | same app build | PASS | PowerShell + WSL tabs interactive in-app, resize via xterm fit addon, closing tab kills shell (0 child processes remain). React StrictMode double-mount did not leak a session. |
| 2026-11-21 | E2E-02 (in app) | App dev build → Fedora 45 reference host | PASS | Host added through UI, fingerprint confirmed against `ssh-keyscan`, interactive SSH tab. Changed-key simulation (pinned value replaced in the app DB): connect refused, warning dialog shown, wrong fingerprint cannot be pinned. |
| 2026-11-21 | E2E-03 (in app) | same | PASS | Listing in Files view; transfers through the same IPC the UI uses: 8 MiB round trip byte-identical, conflict protection, overwrite, cancel of 256 MiB upload with remote partial removed. Native file-picker steps were not automated. |
| 2026-11-21 | M1 exit gate | same | PASS | E2E-01, E2E-02, E2E-03 pass on the reference setup. Not yet covered: passphrase-protected keys end-to-end, reconnect after network loss (REC-01, P1). |
| 2026-11-21 | ADB host protocol spike | Windows ADB server (platform-tools 35.0.2, protocol 41), Android A | PASS | `host:version`, `host:devices-l`, `host:track-devices-l`, `host:transport-id:<id>` + `shell:` all behave as used; unknown transport id → `FAIL no device with transport id`. Legacy `shell:` gives no exit status. |
| 2026-11-21 | E2E-04..07 (partial) | App dev build; Android A on Windows; Android B on Fedora **not visible to Fedora's adb** at test time (`lsusb` shows `18d1:4e11`, no ADB interface) | PARTIAL | A: listed with host+route, Info and confirmed Shell OK, transport change and local server restart handled, Linux host disconnect leaves A available. B-side checks (simultaneous listing in app, command isolation A vs B, physical unplug, unauthorized) **not yet run**. |
| 2026-11-21 | E2E-04, E2E-05 | App dev build; Android A USB on Windows, Android B (Redmi 5A) USB on Fedora | PASS | Both listed at once with correct host/route; command isolation proven with a marker file in `/data/local/tmp` (present on B only, removed afterwards); confirmation/route mismatch refused. E2E-06 (physical unplug) and E2E-07 (unauthorized) still need a person at the phones. |
| 2026-11-21 | E2E-06 | same | PASS | USB cable of Android B physically unplugged from Fedora: B flipped to "Not connected" (route `unavailable`, label kept), action on B refused `DEVICE_OFFLINE` without touching any other device, Android A stayed available and answered `getprop`. |
| 2026-11-21 | E2E-07 | same | PASS | After "Revoke USB debugging authorizations" and replug (USB debugging on, prompt not yet accepted): Fedora adb reports `unauthorized`; app shows "Unauthorized" with accept-prompt guidance; Shell and Info refused `ADB_UNAUTHORIZED`; user label kept. After approval B returned to Available (new transport id) without refresh and answered `getprop`. Note: in "Charging only" USB mode the phone exposes no ADB interface at all and correctly shows as Not connected. |
| 2026-11-21 | M2 exit gate | same | PASS | E2E-04, E2E-05, E2E-06, E2E-07 pass with Android A on Windows USB and Android B on Fedora USB. |
| 2026-11-21 | ADB sync spike | Android A | PASS | `sync:` LIST/STAT/SEND/RECV/QUIT as implemented; 300 KB round trip identical; RECV of a missing file returns `FAIL open failed`; `exec:screencap -p` returns a valid PNG. |
| 2026-11-21 | AND-IMPL-10 (M3 part 1) | App dev build; A on Windows USB, B on Fedora USB via SSH tunnel | PASS | Screenshot, logcat stream, fixture APK install/uninstall, push/pull with conflict protection on both routes. Screenshots/logs were only checked structurally and deleted afterwards (private phone content). |
| 2026-11-21 | Mirroring (AND-IMPL-08/09, POC-06) | App dev build; scrcpy-server v3.3.3 (official SHA-256); A on Windows USB, B on Fedora USB via SSH tunnel | PASS | Both mirrored at once. Input verified on B via `dumpsys window` focus (shade opened by button and by UI swipe, closed by Back). Bug found and fixed: UI input events sent as independent invokes could arrive out of order and break gestures → now queued, with MOVE coalescing. Resource sample with two mirrors: ≈571 MB working set (app + WebView), ≈29 % of one core. Not measured yet: glass-to-glass latency, long-session stability. |
| 2026-11-21 | E2E-08 (Wi-Fi route) | App dev build; Android A over Wireless debugging (same Wi-Fi as the Windows PC) | PASS | Connected from the app; route listed separately (`RAFGT · Wi-Fi`, own transport id); shell, info and mirroring (≈0.8 s start) over Wi-Fi; disconnect isolates only the Wi-Fi route. No third physical phone was used: the Wi-Fi route of A stands in for "Android C". Error paths: malformed code/address → `INVALID_INPUT`, nothing listening → `UNAUTHORIZED`/`HOST_OFFLINE`; pairing code absent from the log. |
| 2026-11-21 | E2E-09 | same | PASS | Independent streams for A and B at once; input injected on B only (verified via `dumpsys window`). |
| 2026-11-21 | Bug fix: stale availability after restart | same | FIXED | Persisted route states were shown as live after an app restart (B "Available" while its host was not connected). Startup now resets all routes to `unavailable` until a watcher observes them; unit test added. |
| 2026-11-21 | MON-IMPL-01 | App dev build; Windows PC + Fedora 45 | PASS | Overview metrics for both hosts; Fedora values equal `free -b` (used = total − available), `df -B1 /`, `nproc`. |
| 2026-11-21 | POC-07 (detection) | Fedora 45 reference host | PASS (see next rows) | Boot target was `multi-user.target` (text mode) → detected as `none`; after the user started the GUI: X11 session, Xfce, display `:0` via lightdm. `x11vnc` not yet installed, so sharing is untested. |
| 2026-11-21 | Build hygiene | Windows dev machine | NOTE | Debug build cache reached 16 GB and filled drive D:; dev profile now keeps line tables only for workspace crates and no debug info for dependencies (target ≈ 2 GB). `sysinfo` pinned to 0.38 because 0.39+ needs rustc 1.95 (toolchain 1.94.1). |
| 2026-11-21 | SECURITY FINDING (fixed) | x11vnc 0.9.17 on Fedora 45 | FIXED | First design used `-unixsock … -rfbport 0 -nopw`. On this build `-unixsock` needs a patched libvncserver (client connections failed) and `-rfbport 0` still opened `[::]:5900` **without a password** on all interfaces. Found during testing within minutes; both processes were killed and 5900 verified closed. Replaced by loopback-only random port + one-time password + post-start `ss` guard that aborts on any non-loopback listener. |
| 2026-11-21 | DESK-IMPL-02/03 | App dev build → Fedora 45 Xfce/X11 via lightdm (`XAUTHORITY=/run/lightdm/<user>/xauthority`, found from the user's own processes; `-auth guess` failed) | PASS | Connected in ≈1.3 s, 1366×768; right-click changed 22/256 sampled pixels (menu), Escape restored most (7 differ, likely live content); listeners only 127.0.0.1/[::1]; no password file left; after Disconnect 0 x11vnc processes. Fixed during test: closing the pane did not always stop x11vnc → `desktop_close` now stops it explicitly. |
| 2026-11-21 | MON-IMPL-02 / PRD scenario E (network part) | App dev build; Fedora Wi-Fi turned off ≈45 s by the user | PASS | Timeline (3 s recorder): 18:31:58 ssh up, B available → 18:34:01 log "heartbeat: host … stopped answering" → 18:34:02 ssh down, ADB watch off, B unavailable, A available throughout. After Wi-Fi returned: Connect → host watching, B available. Detection latency is bounded by the 15 s interval + 6 s probe timeout. |
| 2026-11-21 | M4 exit gate | same | PASS (X11 targets) | Remote desktop on the Fedora X11 session (E2E-10), truthful metrics (MON-IMPL-01), heartbeat (MON-IMPL-02). RDP adapter deferred (no RDP target); Wayland sessions reported unsupported. |
| 2026-11-21 | REC-IMPL-01/02 | App dev build; Fedora 45 | PASS | Connection loss simulated by killing only the app's own `sshd-session` on Fedora (identified by start time; the user's other sessions untouched). Automatic recovery in ≈17 s without user action; tmux-backed tab reattached with its shell state intact. Test tmux session removed afterwards. |
| 2026-11-21 | FILE-IMPL-01 | App dev build; Fedora 45 ↔ Android A (USB on Windows) | PASS | Cross-host streaming both directions with matching SHA-256; conflict and target-mismatch refusals; test files removed from phone and host. |
| 2026-11-21 | WORK-IMPL-01/02 | App dev build; Fedora + Android A/B | PASS | 2×2 workspace (tmux terminal, B screen via Fedora, Fedora files, A logcat) saved, closed and reopened with tmux state intact; host-disconnected case explained per panel and restored by "Connect host"; DB migrated v1→v2 in place. |
| 2026-11-21 | M5 exit gate (E2E-12) | same | PASS | Layout restore, reconnect of eligible sessions (tmux), honest explanation of unrecoverable ones, automatic host reconnect, cross-host transfers. |
| 2026-11-21 | E2E-11 (FLOW-IMPL-01..03) | App dev build; Flutter 3.47.9 on Windows; Redmi 5A (Android 16 / SDK 36, arm64) on Fedora USB | PASS | Build on Windows → install on the Fedora-attached phone → launch → app logcat: all six steps succeeded in 135 s. Bugs found and fixed: (1) `flutter.bat` spawned from the GUI process failed with 0xC0000142 → now started with null stdin and CREATE_NO_WINDOW; (2) cancel killed only cmd.exe → now kills the whole process tree. Gradle daemons stay alive by design (reused by later builds). Debug APK of the fixture is 150 MB, release 41 MB. |
| 2026-11-21 | M6 exit gate | same | PASS | Build on one host, deploy to a phone attached to another, verified running. Remaining gap: Linux build hosts. |
| 2026-11-21 | FLOW-IMPL-04 (M7) | App dev build; Redmi 5A on Fedora USB | PASS | Recipe editor driven through the UI. Permission refusal happens before the run is created (no device side effects). Full 6-step recipe 31 s; embedded Flutter deploy step 34 s (warm Gradle); cancel ≈1 s. Bugs found and fixed: run progress of the previous recipe stayed visible after switching recipes; steps that never ran showed as "pending" instead of "skipped"; runs of deleted recipes were not visible anywhere → "All recipe runs" table. Not covered: recipes targeting a Wi-Fi route, two recipes running at once. |
| 2026-11-21 | M7 exit gate | same | PASS | Repeatable, cancellable, explicitly authorized workflow execution with history. |
| 2026-11-21 | NET-IMPL-01..03 (M8) | App dev build; user's WireGuard (WireGuard for Windows from the official installer, split tunnel `10.8.0.0/24`); Fedora wg0; Windows on phone hotspot over mobile data | PASS | LAN→VPN fallback without user action (same device/route ids), VPN→LAN return, phone shell over VPN 715–840 ms, only SSH leaves the PC, ADB loopback-only on Fedora. Setup findings: WireGuard for Windows with `AllowedIPs = 0.0.0.0/0` enabled its kill-switch and blocked the home LAN; Fedora's custom firewalld zone for wg0 allowed only DNS; a phone hotspot that also shares the phone's Wi-Fi still reaches the home LAN (not a separate network). Fixed during test: a stale LAN path held fallback for 10 s → 5 s. Not covered: Tailscale, VPN-only hosts added from scratch while away from the LAN (key check works over any path, but the first trust was done on LAN). |
| 2026-11-21 | M8 exit gate | same | PASS | End-to-end remote control over the user's VPN with no public ADB exposure. |
| 2026-11-21 | UI-MIG-02 terminal spike (`apps/senvakara`) | Windows 11 Pro 10.0.26300, Rust 1.94.1 (MSVC), Slint 1.18.1 (FemtoVG/OpenGL), 12 logical CPUs, `alacritty_terminal` 0.26.0, WSL Ubuntu-24.04 | PARTIAL | Driven through the Slint debug MCP server (accessibility actions and key events) with screenshots. Works: PowerShell over ConPTY (cursor-position query answered, PSReadLine colours), WSL bash, htop, vim inside tmux, 256-colour and true-colour output, bold/italic/underline/inverse/dim, box-drawing and wide CJK cells on the grid, resize (`tput` reported 165x41 and 120x40), tab titles, closing tabs (0 child processes left, checked with Win32_Process). Throughput: `seq 1 300000` in 2.15 s (debug build). Worst-case redraw (every cell of 120x40 rewritten 115 times/s, colour change every 5 cells): 32–44 fps in an optimised build (LTO off) using about one core; the same test at 165x41 gave 26–32 fps, and a debug build only 2–3 fps. One idle terminal: 0.06 CPU-s in 20 s. Memory with one WSL tab: 69 MB private / 119 MB working set (v0.1.0 Tauri idle: 204 MB private). **Not done or not tested:** mouse reporting, selection and copy, paste (implemented, untested), wheel scrollback (implemented, untested), SSH sessions, key-to-screen latency, real keyboard input (keys were injected). If the worst case matters in practice, the fallback is drawing the grid into one image. |
| 2026-11-21 | UI-MIG-03 H.264 decode spike, offline part (`cargo run --release -p senvakara --example h264_bench`) | Windows 11 Pro 10.0.26300, Rust 1.94.1 (MSVC), Slint 1.18.1 (FemtoVG/OpenGL), 12 logical CPUs, `openh264` 0.9.10 built from source without NASM | PARTIAL | Synthetic scrolling-screen clip encoded with OpenH264 then decoded and converted to RGBA: 720x1280 mean 1.29 ms/frame (3.9 % of one core at 30 fps); 1080x1920 mean 3.37 ms/frame (10.1 %). The clip compressed to 0.7–1.6 Mbit/s although 4 Mbit/s was requested, so a real scrcpy stream may cost more. **Not tested:** a real phone (none attached), the Slint image path, two mirrors at once against the v0.1.0 baseline (about 29 % of one core). |
| 2026-11-21 | UI-MIG-02 terminal spike, second pass | same as the first pass, debug build, window 1100x700 | PARTIAL | Added and exercised through the debug MCP server: wheel scrollback (view moved 3 lines, "Scrolled back" hint shown, typing returns to the live screen); drag selection with highlight and Ctrl+Shift+C (clipboard held the selected text); Ctrl+Shift+V paste of a two-line clipboard into bash (nothing ran until Enter, i.e. bracketed); mouse reporting in htop (a click changed the sort column, the wheel scrolled the process list). Unit tests cover key and mouse encodings. **Not verified:** double- and triple-click selection (the test tool sends one press for a double click; needs a real mouse), real keyboard and latency, SSH sessions. The window title bar follows the Windows theme; forcing dark is not done. |
| 2026-11-22 | UI-MIG-04 VNC spike (`cargo run -p senvakara-desktop --example vnc_probe -- out.png`) | Windows 11 client, `vnc-rs` 0.6.1 over russh `direct-tcpip`; reference Linux host on the LAN, Fedora 45, Xfce on X11 `:0`, x11vnc 0.9.17 | PARTIAL | `vnc-rs` accepts the SSH channel stream directly, so no WebSocket bridge or loopback pipe is needed. x11vnc was started by the same code path as the Desktop button (now `desktop::start_vnc`, guards unchanged: loopback-only port verified with `ss`, one-time password over SFTP, one client). SSH connect 0.23 s, x11vnc listening at 0.88 s, VNC handshake at 1.14 s, first pixels at 1.25 s. Framebuffer 1366x768 received complete with correct colours (saved PNG inspected); a pointer move sent through the client showed the remote cursor at the requested position; 0 listeners left on the VNC port afterwards. **Not tested:** drawing into a Slint image, typed text and clicks, interactive frame rate (the screen was static: 5.8 rectangles/s), Tight/JPEG rectangles (none were sent), and the Tauri Desktop pane after the `start_vnc` refactor. |
| 2026-11-22 | UI-MIG-06 backend extraction (`crates/app`) | Windows 11, Rust 1.94.1 | PARTIAL | `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` (82 passed) clean; `grep -rn tauri crates/app` empty; `cargo run -p senvakara-app --example headless_smoke` passes (single-instance refusal, lists, local metrics, PowerShell terminal with ordered input and resize). **Not run:** the Tauri app smoke test (connect, terminal, mirror, SFTP, desktop) after its commands became adapters. |
| 2026-11-22 | UI-MIG-07/08/09 first slice in the Slint app (debug build, driven through the Slint debug MCP server) | same; reference Linux host on LAN; phone 2201117PG on Windows USB | PARTIAL | Home shows the real inventory from `crates/app` (2 hosts, 3 device routes, live summary, inspector with details, network paths and actions). SSH terminal tab on the Linux host: prompt, `uname` output, title from the shell. Android screen tab on a real phone: scrcpy 576x1280 decoded with OpenH264 into a Slint image, 68 of 69 packets produced a frame once whole packets were decoded with `Flush::NoFlush` (per-NAL decoding with the default flush failed after two frames); the Notifications and Back buttons changed the phone screen. Closing a running session asks first. **Not measured:** mirror CPU in an optimised build (debug build with logging used about half a core while animating), touch and keyboard input on the mirror, two mirrors, a phone behind the Linux host. |
| 2026-11-22 | UI-MIG-08/09 Android tools in the Slint app (debug build, Slint debug MCP server, screenshots inspected) | Windows 11; phone 2201117PG on Windows USB | PARTIAL | Logcat tab streams, filter is case-insensitive, buffer capped at 5000 lines while streaming; device info; shell command with confirmation (`getprop ro.product.model` returned the model); 104 user packages listed; screenshot taken and saved as a valid 1080x2400 PNG (phone asleep, image black); rename, forget, uninstall and install dialogs opened and cancelled; Add over Wi-Fi dialog scans, validates the pairing code and reports a failed connect to an unreachable test address. 29 unit tests in the app at that point. **Not verified:** a real install or uninstall, pairing, a successful Wi-Fi connect, rename/forget, a log flood from a phone, job progress on a real install. |
| 2026-11-22 | UI-MIG-08/09 hosts, files and remote desktop in the Slint app | same; Linux host Fedora 45 Xfce/X11 with x11vnc on the LAN; phone on Windows USB | PARTIAL | Host form validation and discard guard; Browse dialog; remove-host and remove-VPN confirmations opened and cancelled. Files tab: a 32-byte test file made all six supported trips (PC to host, host to PC, PC to phone, phone to PC, host to phone, phone to host) with identical content, confirmations for phone copies, replace-on-conflict three times; test copies removed from the host and the phone. Remote desktop tab: connected, scaled to fit, pointer move seen on the remote screen, View only stops input; after closing the tab or the window `ss` showed 0 listeners on the VNC port and no x11vnc process. 49 unit tests. **Not verified:** saving, editing or removing a host, passphrase and VPN changes, keyboard, clicks, wheel and Ctrl+Alt+Del on the remote desktop, cancelling a transfer, large-file progress, right-click menus under a real mouse. Folder copy is not built. |
| 2026-11-22 | UI-MIG-10 workspaces, automations, settings, palette in the Slint app | Windows 11; Linux host on LAN; phone on Windows USB | PARTIAL | A 2x2 test workspace (PowerShell, SSH, logcat, one empty slot) was saved, closed, reopened with panels in the same slots and deleted; stored JSON is the v0.1.0 shape plus `layout.slots`; an existing v0.1.0 workspace opened unchanged (tmux terminal, files and logcat live side by side after connecting the host). A test recipe with one 1 s wait ran to Succeeded, appeared in history and was deleted. Deploy form validation and confirmation checked, no build run. Settings saved to `settings.json`; decoder self-test passed; `AboutSlint` attribution shown. Whole workspace: fmt, clippy `-D warnings`, 166 tests pass. **Not verified:** a Flutter deploy, recipe steps other than wait, cancelling a run, native Browse dialogs on these pages, tmux reattach content, window at 900x560. |
| 2026-11-22 | UI-MIG-11 benchmarks, Slint app `cargo build --release -p senvakara` (LTO), no sessions open | Windows 11 Pro 10.0.26300, 12 logical CPUs | PARTIAL | Startup to window: 497 ms first, 137 and 144 ms after (v0.1.0: 819 / 534 ms). After 90 s idle on Home: 50.9 MB private, 106.8 MB working set (v0.1.0: 204 MB private) — the <150 MB target is met. Idle CPU on Home over 30 s: 0.73 % of one core (v0.1.0: 0.08 %): worse, the local health sample every 5 s is the likely cause and is not yet profiled. **Not measured:** the 5-minute idle protocol of `tools/bench/measure.mjs` (the script still needs the WebView2 debug port), mirror CPU in this build, two mirrors. |
| 2026-11-22 | UI-MIG-12 release 0.2.0 after removing `apps/desktop` | Windows 11 Pro 10.0.26300, Rust 1.94.1, 12 logical CPUs | PARTIAL | `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (163 passed) clean with the Tauri crate gone. `cargo build --release -p senvakara` and `cargo packager --release` produced `target/release/bundle/senvakara_0.2.0_x64-setup.exe` (12.0 MB). `node tools/licenses/gen-notices.mjs`: 420 Rust crates, 257 licence texts, 33 crates without a licence file listed by metadata. `node tools/bench/measure.mjs target/release/senvakara.exe --idle 120 --runs 3`: one process, 51 MB private, 107 MB working set, idle CPU 0.73 % of one core (0.06 % of the machine); its startup figures (64–84 ms) are below the script's own resolution of about 0.2 s, so the earlier direct measurement (137–497 ms) is the one to quote. **Not done:** the installer was not run; CI not run on GitHub; the 300 s idle protocol was shortened to 120 s. |
| 2026-11-22 | Idle CPU after 0.2.0: profile and fix, renderer comparison (release build, LTO) | Windows 11 Pro 10.0.26300 (dark app theme), 12 logical CPUs, Intel GPU (`igxelpicd64.dll` OpenGL driver), Home with this PC and one phone on USB, no sessions open | PARTIAL | Per-thread CPU over 60 s (`TotalProcessorTime` per thread, start address mapped to its module). Before: 1.20 % of one core; the UI thread spent about 27 ms per 5 s health sample rebuilding every list, and a priority-15 thread of the Intel OpenGL driver spent about 230 ms per minute. After redrawing only the sampled host card and reading disk free space only: 0.86 % (UI thread 328 → 141 ms per minute); with a 30 s interval 0.52 %, almost all of it the driver thread, so the sample is not the rest. `SLINT_DEBUG_PERFORMANCE=refresh_lazy,console`: 0 frames per second between samples. Software renderer (now the default): idle 0.10 % and 0.23 % in two 60 s runs (Windows CPU-time granularity is 15.6 ms); `SLINT_BACKEND=winit-femtovg` in the same build: 0.42 %. Terminal, one PowerShell tab: `1..5000000 | ForEach-Object {...}` flood used 98.8 % of a core with the software renderer and 102.5 % with OpenGL; a 100-lines-per-second `Get-Date` loop used 44.4 % with OpenGL. Screenshot of Home with the software renderer: drawn correctly, dark title bar. **Not measured or not verified:** the 100-lines-per-second loop with the software renderer (that run's keystrokes did not reach the window; the result was discarded), mirror CPU with the software renderer (needs the phone driven by hand), two mirrors, the dark title bar under the light Windows theme, PCs with other GPUs. |

### Reference environment (POC-01)

| Component | Observed |
|---|---|
| Windows client | Windows 11 Pro 10.0.26300, WebView2 157.0.4341.60, Rust 1.94.1 MSVC, Node 24.14.0, WSL 2.5.9 (Ubuntu-24.04) |
| Linux reference host | Fedora Linux 45, **Xfce desktop** (not GNOME → GNOME Remote Desktop does not apply; M4 must evaluate xrdp / x11vnc), x86_64, sshd on LAN :22 reachable from Windows |
| Android A | Xiaomi 2201117PG, Android 13 (API 33), USB → Windows |
| Android B | Redmi 5A, USB → Fedora |
| Network | Same LAN (Wi-Fi), manual IP; no firewall changes were required for SSH |

## 10. Workflows production round (plan phase 11, WF-PROD-01..38)

How the round (about 390 files, six pull requests) was checked, how to repeat it, and what was not checked. Results are recorded in `TASKS.md` under each `WF-PROD-NN`; this section is the method and the honest gaps.

### 10.1 Gates

For every plan phase, on the development PC (Windows):

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

At the end of phase 5 the test counts were 469 for the app UI crate, 174 for `senvakara-app`, 262 for `senvakara-workflow` and 62 for `senvakara-storage` (pull request descriptions; the counts move with every change). Beyond the unit tests: the module lint (`tools/module-test/lint.sh --base main`, shellcheck excluded without Docker) and the checks below.

### 10.2 In-process SSH host

`crates/app/src/wfrun/tests/fake_host` is an SSH and SFTP server inside the test process (russh). The real runner talks to it, so the tests need no network: a sudo password that is refused ends as `SudoAuth` with nothing uploaded and the cache entry dropped, a channel that drops while a script applies ends as `Lost` after one attempt, Cancel sends the process-group kill on a second channel, a refused connection is tried three times, a cancelled Copy files transfer is stopped, and the detail reads and the cache behave as designed (`tests/ssh.rs`, `tests/copy.rs`, `tests/detail.rs`, `tests/node.rs`). The engine itself is tested with a scripted `NodeRunner` and paused tokio time (`wfrun/engine/tests`): host limit, serial order equal to the old loop, retry rules, failure edges, cancel within one tick.

### 10.3 Module harness

Six systems in CI: Debian 12 and 13, Ubuntu 22.04 and 24.04, Rocky 9 and Fedora 44 (section 2a). Rocky 9 and Fedora 44 run in CI only; no result is recorded here.

### 10.4 Real-host probe

`crates/app/examples/wf_prod_probe.rs` drives the real backend against two throw-away VPS registered in Hosts as `vps-test-ubuntu` (Ubuntu 24.04) and `vps-test-fedora` (Fedora 44, SELinux enforcing). No address or credential is in the repository. Modes:

| Command | What it does |
|---|---|
| `cargo run -p senvakara-app --example wf_prod_probe` | Twelve checks: survey, hosts in parallel and one at a time, a failure that skips its dependants, a failure edge with `continue_on_error`, retry of what failed, a node time limit, a dry run that leaves the host byte-identical, preflight, run history and paged log reads, a secret echoed in twelve forms that must be absent from the log API and the raw log file |
| `... -- seed <folder>` | Copies the database into a new folder, saves one "Probe demo" workflow and exits; nothing runs and no host is contacted. Start the app on it with `SENVAKARA_DATA_DIR=<folder>` |
| `... -- modules <os-id> <dry\|run\|remove> <module id>... [--set module.param=value]...` | Dry-runs, runs or removes bundled modules in the given order on the test host that reports that system; `run` and `remove` change that host |
| `... -- phase5` | Needs one Ubuntu and one Fedora test host and `SV_PROBE_SUDO_PASSWORD`. Node states with details, root-only details on demand, outputs and inputs across hosts, the Copy files node; installs and removes nothing |

Safety rules, all in code: the probe works only on hosts whose name starts with `vps-test-` (`PREFIX` in `wf_prod_probe/lab.rs`) and stops when fewer are found; it never opens the owner's data folder but copies the database and its WAL files to a scratch folder under the temp directory, starts the app there and deletes the folder at the end (except `seed`, which keeps it); it never deletes a host; its scripts touch only `/tmp/sv-prod-probe` on the host, which the last step removes also after a failure; check 11 stores one random secret in Credential Manager and deletes it again also when a check fails; the sudo password comes from `SV_PROBE_SUDO_PASSWORD` or the saved sign-in password, never from an argument; a setting without a default that no `--set` names stops `modules` before anything is sent; the exit code is non-zero when a check fails. Only `modules run` and `modules remove` change a host beyond `/tmp`, so run those on the test hosts only.

### 10.5 Second app instance and the debug MCP server

The owner's app may be running, so UI checks use a second instance on a scratch data folder, driven through Slint's debug MCP server (accessibility tree, positions, pointer and key events sent to that window only). Never send keystrokes to the foreground window.

- Build with the server: `SLINT_EMIT_DEBUG_INFO=1 cargo build -p senvakara --features slint/mcp` (if the owner's exe is running, rename it first; Windows allows it). The build adds a few GB to `target/`.
- Start it with `SENVAKARA_DATA_DIR=<scratch folder>` (its own database, so the single-instance guard does not fire), `SLINT_MCP_PORT=9315` and `SENVAKARA_WINDOW_SIZE=1280x800`. Seed the folder with the probe's `seed` mode to get hosts and a demo workflow. Stop it by its exe path, never by process name.
- Clicks on rows inside a `PopupWindow` land in the wrong place (their reported position is popup-local); use the accessibility action of the row instead. A real click on such a row is therefore unverified.
- A native file dialog cannot be driven this way, so export and import through the dialog were not exercised.

### 10.6 Canvas performance (WF-PROD-37)

Measured 2026-12-04; result: **fails the drag budget**. Release build (LTO), software renderer, i5-12450H with 12 logical CPUs, Windows 11 Pro 10.0.26300. Data from `cargo run -p senvakara-app --example wf_bench_seed -- <data folder>` (Bench 50: 1 machine and 49 scripts, 123 connections, Auto layout, one frame around 10 nodes; Bench 100: 251 connections). The gesture was driven by a temporary in-app driver through the canvas's own callbacks (3 px every 16 ms, alternating direction; never committed), and CPU is `TotalProcessorTime` over 10 s starting 3 s into the gesture, as a share of one core, median of 3 runs with the range in brackets. Frames from `SLINT_DEBUG_PERFORMANCE=refresh_lazy,console`.

| Scenario | Share of one core | Budget | WF-IMPL-13 (2026-11-28) |
|---|---|---|---|
| Idle, 50 nodes | 0.6 % [0.6-0.8], 0 fps, 18.3 MB private | about 0 | 0 fps |
| Idle, 100 nodes | 1.2 % [1.1-1.4], 0 fps, +0.9 MB private | +15 MB | +1.6 MB |
| Drag one card, 1280x800 | 39.6 % [36.8-40.3] | 25 % | 47.5 % and 44.6 % |
| Drag one card, 1600x1000 | 59.5 % [48.7-61.5] | 25 % | 66 % |
| Drag ten cards | 64.6 % [60.0-65.1] | 20 % | not measured |
| Drag a frame with ten members | 65.9 % [62.8-66.0] | 20 % | not measured |
| Marquee over 50 nodes | 44.8 % [37.8-47.8] | 20 % | not measured |

Idle and memory pass. Every moving scenario fails. A card dragged entirely off screen still costs 23.6 % [22.9-24.4]: Slint 1.19 visits every item on every frame when it computes dirty regions, and that floor grows with the item count (one card in Bench 100: 60.8 %). The rest is painting the dirty area; ten cards or a frame dirty nearly the whole canvas, and during a marquee every card's highlight binding re-evaluates on each move. Cutting each curve into bands so less of it is rasterised was tried in an A/B build and made every scenario 5 to 10 points worse (about 615 more items), so it was dropped. Items per card: 11 (10 below 67 % zoom, +3 with the action pill, +1 with a summary line); per connection: 1; per frame: 3 (15 when selected).

Not decided: leaving cards and curves outside the visible canvas out of the item tree would remove most of the floor, but those cards would then be missing from the canvas's accessibility tree (the Outline still lists every node).

### 10.7 Not verified

Compiled from the "Not checked", "Not tested" and "Not done" parts of the Phase 11 progress lines in `TASKS.md` (2026-12-03 and 2026-12-04); nothing here has been shown to work. Anything not listed was either covered by a test or seen as stated in `TASKS.md`. WF-PROD-36 (the full real-host matrix) has no recorded result there as of this entry.

- **Measurements.** CPU while dragging one card, ten cards, a 50-node marquee and a frame with ten members; idle fps, also during a run; the drag CPU and item-count baseline of WF-PROD-04. A release build was not possible on the development drive.
- **Test hosts and CI.** The non-root sudo user on each test host (the hosts sign in as root, where sudo accepts any password). Shellcheck and the container cases of every module; the Rocky 9 and Fedora 44 images, `run.sh` for them and the two new CI jobs (first run on the pull request). Rocky, AlmaLinux and RHEL on a real host.
- **RHEL family on a real host.** System update's apply on Fedora; a moved SSH port with its SELinux label; the rollback of the firewall node and of SSH hardening; the remove scripts on Fedora. The three new templates (Docker host, web server, PostgreSQL host) on a host.
- **Canvas gestures in the running app.** Clicking an edge, Alt without snap, Space+drag, middle-button and Hand-tool pan, the hint line going away, pointer cancel during a drag, Space held across a focus change, resize cursor names, items built with `for` and `if` inside a context menu; dragging and resizing a frame, renaming it in place, its look at low zoom; paste position under the pointer and pasting an anchor.
- **Keys, menus and undo in the running app.** F2, Shift+arrows, Ctrl+L, H, Ctrl+X; a text field keeping its own Ctrl+Z; the edge and empty-canvas menus, the Menu key and Shift+F10, running an item from a menu; 100 undo steps and typing in one field as one step; any Outline key; Rename; the save chip while saving and when not saved with Retry; adding a template from the gallery. Known gap, not fixed: undoing the removal of a node can bring back a reference to a secret that was already deleted from Credential Manager.
- **Import and export.** Export and import through the file dialog; the Review script badge and Mark as reviewed.
- **Runs and history in the running app.** Run from here, Retry failed (the probe covers retry-failed), Open log, a past run opened read-only; the Failed and Skipped words on cards that were off screen; the "Before this can run" panel with a real blocker; disk, memory and port warnings on a host that triggers them; the Low and Medium risk dialogs; window widths below 1280 px. A dry run of a single node and next-step sentences for past runs do not exist yet.
- **Sudo cache in the running app.** A wrong password reopening the prompt, the Forget row and expiry after 15 minutes. The unit and fake-host tests cover store, expiry with an injected clock and drop on rejection.
- **Node states and actions in the running app.** Not installed with Install, Failed, Needs apply, Restart, a compose app, Unsupported on Fedora, the dnf script line and the override warning in the inspector, the System section after a refresh, the re-probe after a run that changed the host, every icon at 16 px in the Outline, the ports and container blocks of the Live section, Show firewall rules.
- **Phase 5 features in the running app and on hosts.** The Outputs and Inputs blocks, the Copy files picker and its confirmation text, the MariaDB, Redis and Valkey pings on a host, cancel in the middle of a Copy files transfer on real hosts (covered against the in-process host), files near the size cap. Secret outputs between nodes are out of scope by design.
- **Code motion (WF-PROD-01).** A token-level multiset diff of the split files (a sorted-line comparison was done), and the inspector's posture, service, script, watch and runs sections after the split.
- **Pointer spike (WF-PROD-02).** It is a reading of the pinned Slint 1.19.0 sources; the behaviours it names were seen at runtime only where the items above say so.
- **Storage.** The total log size cap of 512 MiB planned in WF-PROD-06 is not built.

## 11. App monitoring round (plan phase 13, MON-IMPL-10..54)

How the code of plan phases 1 to 7 was checked up to 2026-12-12 and what was not. The status of each task is in `TASKS.md`. No phase gate of MONITORING.md section 12 has been observed.

### 11.1 Gates

The same three commands as section 10.1, on the development PC (Windows). The combined run of 2026-12-12 on `integration/monitoring`, after the first merge of the lanes: `cargo fmt --all --check` clean, `cargo clippy --workspace --all-targets -- -D warnings` clean, `cargo test --workspace` 2336 passed, 0 failed, 4 ignored. Two defects showed only in that run and were fixed there: the agent did not compile against a journal selector another lane had added, and two exported types had the same name.

Work after that run was checked by its own lane only (fmt, clippy and the tests of the crates it touched). Last counts reported: `senvakara-monitor-core` 434 in the library plus `parsers_hostile` 38, `intake_hostile` 17, `sourcemap_hostile` 12 and 45 in the other integration tests; `senvakara-storage` 93; `senvakara-workflow` 281; `senvakara-agent` 186 passed, 1 ignored; `senvakara-app` 357 passed, 2 ignored; `cargo test -p senvakara monitoring` 289 passed, 1 ignored. These branches are not yet merged together, so no workspace run covers all of them.

Known flaky test: `monitoring::chart::gate::eight_series_over_48_hours_rasterise_within_a_second_in_a_debug_build` is a timing test; it failed twice (1.16 s against 1 s) while other builds ran on the PC and passed when run alone.

### 11.2 Fakes and fixtures

- **Agentless sources (MON-IMPL-17 to 20)** are tested at the service level against the fake SSH host (`wfrun/tests/fake_host`, with a `hang` knob for followed readers) with scrubbed real captures from Ubuntu 24.04 in `crates/monitor-core/tests/fixtures/{logs,access,security}` (addresses mapped to 192.0.2.0/24). Covered: a known line found by text, level and source; a huge output stops at the byte or line cap with a resume point; cancel ends the reader by pid and sees its channel close; a hostile unit name or path is refused before any exec; access counts equal the hand count (27 requests: 18 of 404, 5 of 200, 4 of 400); the hint when no response time is logged; a failed login, a new listener and a new key across two reads; a password host is skipped unprompted; an unavailable part has a sentence. Certificate expiry uses three self-signed certificates made locally and a captured `s_client` output against a loopback server.
- **Storage** tests cover schema v11 to v16: apps and components, connections without a token column, rule seeds given once, inbox folding and caps, the settings floor, agent cursors, pushed rule sets and named log files.
- **Providers, alerts and background polling (MON-IMPL-22 to 32)** use a fake vault and a fake provider API for connections and provider data, synthetic live events for the alert engine, and a fake collector with tokio's clock paused for background polling: when it runs (window hidden, tray on, an app switched on), the 60 s interval and 30 s floor, only the components and hosts a rule needs, back-off, a host key unknown or changed (skipped, never prompted, marked), provider polls for switched-on apps only, and Quit.
- **Agent client (MON-IMPL-40)**: a fake agent over an in-memory duplex (welcome, mismatch, banner, hello and request time-outs, truncated and oversized frames, cancel, unauthorised); a fake dialler for the sync (rules pushed once, the unsupported list, a version bump, delegated rules skipped, a wrong or missing secret, event catch-up with a stored cursor, fallback without an agent, history); the fake host for the upload (exact bytes, a wrong hash never sent, machine type checks).
- **Agent (MON-IMPL-34 to 37)**: the protocol server over in-memory pipes; the store with a test clock (the 200-series, 200-day case is `#[ignore]`, over two minutes in a debug build); collectors over a stand-in for the host's files.
- **Docker gate**: the gate client, the container follower and the container watch are tested against a loopback stand-in that checks each request against the gate's own `decide`.
- **Hub**: uptime checks against local stand-ins; intake against the MON-SPIKE-06 envelopes (`*.envelope` is byte-exact through `.gitattributes`) and the real listener; source maps with synthetic bundles (traversal, absolute path, an 8 MiB bomb, not a zip, broken CRC, ZIP64 and multi-disk, the pending cap, the token).
- **Install modules**: `monitoring.agent` and `monitoring.hub` have catalog, risk and case tests, and harness cases (`tools/module-test/cases/monitoring/{agent,hub}.json`) that need the x86_64 agent built in the same `modules.yml` run (`MODULE_TEST_AGENT_BIN`; skipped without it). The agent case covers a wrong hash refused without changes, install with Docker and the gate, health as the signed-in user, update over an older stand-in, refused and forced downgrade, and remove keeping `/var/lib/senvakara-agent`. `release.yml` fails when an agent binary is missing or its hash differs from the one compiled into the app. None of this has run.
- **Desktop UI**: view models are built in Rust and unit-tested (sorting, table cells, log line handling, access report rows, security rows, alert entries and jumps, connection wording). The `.slint` files are only compiled.

### 11.3 Real hosts (read-only)

Nothing was created or changed on a host. On Ubuntu 24.04 test hosts: `/proc` and cgroup captures (also from Fedora 45) became fixtures; the scan and usage scripts ran on two hosts, where memory and process counts equalled `docker stats` exactly, unit memory was within 1 % of `systemd-cgtop` and CPU agreed in scale only; the log source probe, journal, Docker and file reads ran as root, as an unprivileged user and with the `adm` or `systemd-journal` group; followed readers were ended by pid and were gone about 2 s later; the combined security read was checked part by part; for the agent module, the systemd version, the groups, the tools and the Docker socket's mode were read. The Fedora host accepts a password only and was not reached by the later lanes.

### 11.4 Hostile input (MON-IMPL-52)

```sh
cargo test -p senvakara-monitor-core --test parsers_hostile -- --nocapture
cargo test -p senvakara-agent --lib hub::intake::tests::hostile -- --nocapture
cargo test -p senvakara-app --lib monitoring::agent::tests::hostile -- --nocapture
```

Deterministic (fixed seeds), no added tool, nothing ignored, under about 10 s together in a debug build. Runs recorded from the lane's `--nocapture` output, debug build:

| Test | Input | Result |
|---|---|---|
| intake, silent connections | 40 connections that send nothing; 2 workers, queue of 2 | 36 answered 503, 4 answered 408, all within 640 ms; the listener answered again |
| intake, slow head and slow body | 1 byte per 50 ms | cut with 408 at 821 and 828 ms |
| intake, bad `Content-Length` | 9 broken values and a doubled header | 400 |
| intake, lying `Content-Length` | 4096 and 2^63-1 with no body | 408 after 303 and 302 ms |
| intake, gzip bomb | 16 MiB of zeros (16 KB sent) | 413 in 9 ms |
| intake, zlib bomb | 16 MiB of zeros | 413 in 18 ms |
| intake, gzip inside gzip | 172 B | 400 in 2 ms |
| intake, empty gzip members | 20,000 members | 400 in 5 ms; nothing stored |
| agent, flood of text | up to 44 MiB | not an agent; 498 characters kept (limit 512) |
| agent, endless welcome | 1 byte per 100 ms | time-out at 10 s |
| agent, lying length and slow drip | | the call times out at 5 s, the connection ends at 25 s |
| agent, unknown or desktop frame kinds | 0x7f, HELLO, REQUEST | protocol error |
| agent, stream that ignores CANCEL | | cancelled 5 s after the cancel |
| agent, endless empty chunks | | fails with its sentence at 65 s |
| agent, rules version `u64::MAX` | | the sync completes |
| agent, oversized answer through the App | | unreachable; the rules stay in the desktop |

The agent rows run with the clock paused, so their times are virtual. Parsers of `monitor-core`: 51 runs in 38 tests, all passing, seeds 0x5eed0101 to 0x5eed0b02, 329 to 4033 inputs each (300 to 4000 mutants of real fixtures plus 29 to 34 worst cases: empty, a 512 KiB line, 100,000 newlines, all NUL, nesting of 100,000, number overflow, a byte-order mark, CRLF). Each call is bounded to 2 s, each run to 20 s, and the output size is bounded. Slowest: `LineReader` over container and file lines 1325 ms, security events and summary 1152 ms, search and count over time 721 ms, the rest at most 250 ms; decoding an intake body took 3.3 s before the gzip member cap and 87 ms after.

Defects found and fixed: gzip members without a cap at intake; an overflow on an agent's rules version; a stream that waited forever after CANCEL; a history read without a time bound; and one test that failed on a busy machine (the intake's busy answer was probed before a worker was ready).

Not done: coverage-guided fuzzing; the production time-outs (the tests use short ones); intake behind a real TLS proxy; the source map bundle reader against mutated real archives (only against crafted ones); the agent client over a real SSH channel.

### 11.5 Not run

Nothing below has been shown to work.

- **The running app.** No Monitoring screen was ever opened: layout, scrolling of long lists, keyboard reach, focus, screen reader output, narrow widths, the theme tokens added for the tabs, the scan dialog, confirm dialogs, the jump from an alert, the badges. The check on a hidden desktop through the Slint debug server (section 10.5) is still to do.
- **The chart gate.** Not measured in a release build or a real window.
- **Linux.** The agent, the hub, the Docker gate, both install modules and their unit sandboxes have never run on a Linux host or container. The code behind `cfg(unix)` (the Unix socket server, the gate's socket client) was not compiled on the development PC: a musl build needs a C cross compiler for `ring`, and `cargo-zigbuild` and Zig are not installed here. Shellcheck is not installed; `bash -n` passed on every script.
- **CI.** `release.yml`, `ci.yml` and `modules.yml` have not run with these changes, so the agent build, the hash hand-over to the Windows job and the installer carrying the binaries are unproven.
- **Live providers.** No request was sent to Vercel, Cloudflare or Supabase, and none to GitHub for the security alerts; no real token was used.
- **A real agent.** The desktop's client, the rule hand-over, the catch-up and the history were tested with fakes only; the install workflow was validated, not run. Migrations 0015 and 0016 were not tried on an existing user database.
- **A real SDK and a real bundler.** No error was sent from an application to the built hub; no source map was uploaded from a production Next.js build.
- **Tray and toasts** (MON-IMPL-31, 33), including the owner's manual clicks left open by MON-SPIKE-04. The steps are in section 11.6; none was performed.
- **MON-IMPL-51 ran on Windows only.** To do on a Linux host: the *(Linux)* tests of `follow/file.rs`, the systemd units (sandbox, `TasksMax`, gate socket 0600), and the `monitoring.agent` and `monitoring.hub` remove order against Caddy and nginx.
- **MON-IMPL-56 (ADR-057) ran on Windows, plus a musl build of the agent and its test binaries with `cargo-zigbuild` (compiled, not run).** To do under systemd: the hub as `senvakara-hub` with the socket on stdin (`StandardInput=socket`, `Accept=no`), `senvakara-hub.sock` refusing the agent's group, the hub's sandbox (`ProtectProc=invisible`, `InaccessiblePaths`, ping under `ping_group_range` with the hub's group), the agent with `RestrictAddressFamilies=AF_UNIX`, and the move of an install from before ADR-057 (old drop-in, `hub.db` in the agent's folder, both folders refused). The harness cannot place the old drop-in (its folder name has a dot), so the move is covered by `crates/workflow/src/catalog/hub_split.rs` reading the scripts only. Shellcheck was not run.
- **Hosts.** Debian, the RHEL family other than the Fedora captures, Alpine or BusyBox, cgroup v1, Podman; Caddy sites and `dnf` output on a real host; a real `access.log.1`; a container restart while it is followed; a new listener or key between two reads; certificate expiry against a real endpoint.
- **Soak runs.** Background polling over hours, and the day-long agent run of MON-SPIKE-07 and MON-IMPL-41, are deferred to the end of the round.
- **The distribution matrix** (MON-IMPL-53), the security review (MON-IMPL-51), and the Hub page, the Uptime and Errors tabs and the agent set-up screen (MON-IMPL-40, 45, 49), which are built but were never rendered; the steps are in section 11.6. The security review (MON-IMPL-51) is done (SECURITY.md section 11); what it could not run is the item above.

### 11.6 Manual steps (none performed yet)

None of the steps below has been performed. Tray icon and toasts are the user's own desktop, so a person clicks them; do not drive them with keystrokes sent to the foreground window. Use a scratch data folder (`SENVAKARA_DATA_DIR`, section 10.5) so the owner's app is not touched; the second-launch pipe is named after that folder. The other screens can be driven through the Slint debug server (section 10.5). Hosts and addresses below are examples (`hub.example`, `app.example`, 192.0.2.0/24); use a test host with the agent set up.

**Tray (MON-IMPL-31)** *(Windows)*

1. Start the app. Open Monitoring, an app, the Alerts tab, "Notifications". "Keep running in the tray when the window is closed" is off. Expect no tray icon. Close the window: the process ends.
2. Start again and tick the setting. Expect a tray icon whose tooltip is "Senvakara" or "Senvakara: N open alerts". Close the window: it hides, the icon and the process stay.
3. Left-click the icon: the window shows in front. Right-click: the menu has "Open Senvakara" and "Quit"; Open does the same as the click.
4. With a terminal or SSH session open in a tab, hide the window and bring it back: the session is still open.
5. With the window hidden, start the app a second time on the same data folder: the first window comes to the front and the second process ends within about a second.
6. Choose Quit in the tray menu: the process and every child it started (SSH sessions, a remote desktop helper) are gone, and the icon is gone.
7. Untick the setting while the window is open: the icon goes; closing ends the app again.

**Background reading (MON-IMPL-32)**

1. Under "Background reading" tick one app, leave another off, set "Read every" to `30s`. Hide the window.
2. Expect only the ticked app's hosts to be read, no sooner than every 30 s, and no password, passphrase or host-key prompt. A host that needs one is listed under "Hosts left out" and is not tried again until the next start. Show the window: the background mode stops.

**Notifications (MON-IMPL-33)**

1. Lower the threshold of a rule of a test app so that it fires. Expect one toast with the app, rule and component. The same alert does not toast again until its repeat interval has passed.
2. Tick "Show only the app in a notification". Fire another alert: the toast says "1 alert in <app>" and names neither the rule nor the component.
3. Click a toast: the window comes to the front at what the alert is about (the same place as "Jump to the cause"). Click a summary toast: All apps opens.
4. Quit, let a rule fire while the app is closed if an agent is set up (or fire one, then restart), and start the app: one summary toast lists what is open.
5. Fire the same alert twice within 10 s: one toast. Click a toast after Senvakara has ended: nothing opens (the activator is not built; the alert is in the inbox).
6. Check that the toast is shown under the name Senvakara; its identity is written per user under `HKCU\Software\Classes\AppUserModelId\dev.senvakara.desktop`.

**Agent set-up and history (MON-IMPL-40)**

1. Hosts page, a host without an agent: "Set up monitoring" opens the options dialog. Continue: the sudo prompt appears; a wrong password gives the failing step's message and does not reopen the prompt. A right one shows the run's progress and ends with the agent healthy.
2. Update, "Check again", "Remove agent" (confirm; the data stays on the host) and "Forget agent" each do what their label says.
3. Metrics tab of a component on that host: the 6 h to 30 d ranges can be picked after the agent has history, and without an agent they are locked with a reason. No moment is drawn twice where history meets the live window.

**Hub page (MON-IMPL-47)**

1. Hub, "Hub host": pick a host with an agent. "Set up hub": choose uptime checks, error intake, "Publish the intake through" (none, Caddy, nginx, Cloudflare Tunnel), a domain such as `hub.example`, the port and the caps. The sudo prompt and the run progress behave as on the agent card. Afterwards the state sentence says the hub is healthy.
2. "Save address" keeps the public address; DSNs and heartbeat URLs use it. "Check the hub again" re-reads the state. "Remove hub" (confirm) takes the proxy site down before the intake port is freed; "Forget hub" only forgets the choice.
3. From outside the host only the intake path answers (MON-IMPL-47's pass line).

**Uptime (MON-IMPL-45)**

1. "Add endpoint" with `https://app.example`; then "Add check" of each kind (HTTP, TCP, DNS, certificate, heartbeat). A bad value is refused with a sentence.
2. Open a check: the history bar, response times, availability and incidents show for each time range. Compare the availability with a hand count of the stored results (the pass line of MON-IMPL-45).
3. Stop the endpoint: after the configured failures an incident opens and an alert reaches the inbox; start it again and the incident closes.
4. Add a maintenance window (once and weekly) and remove it; a paused check is not listed as a window and does not open an incident.
5. A heartbeat check shows its token and ping URL once in a dialog with a copy button per line; "Done" closes it; opening the check again does not show the token. "New token" makes a new one.
6. All apps has an Uptime column that matches the tab.

**Errors (MON-IMPL-49, 50)**

1. "Create project", then Keys and DSNs: "Copy DSN", "Add key", "Revoke". Pick each framework: the snippet is shown and "Copy snippet" copies it.
2. Send the same error twice from a real Sentry SDK: one issue with count 2; a different error is a second issue. Resolve, Ignore, Reopen and Close change the state; a resolved issue that recurs reopens and alerts.
3. Open an issue: events, stack trace (raw when no map exists), breadcrumbs, tags and request. Send an event whose message holds markup and a URL: it is drawn as plain text, not a link.
4. "New upload token" shows it once; upload a production bundle's source maps with the bundler plugin; the release appears under Source maps and a new event shows original files and lines. "Delete maps" removes them and the event shows raw frames again.
5. An alert about an issue: its jump opens the Errors tab at that issue.
6. For every screen above: Tab reaches each control in order, the focus is visible, a screen reader reads the accessible labels, and the layout holds at the minimum window width.
