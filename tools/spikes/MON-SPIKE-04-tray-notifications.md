# MON-SPIKE-04 — Tray, close to tray, single instance and toast notifications on Windows

> The throw-away code of this spike (`tools/spikes/mon-NN-*`) was removed from the tree on 2026-12-11 to keep the repository clean. Paths below that point into it are in git history at commit `5bbeb79`. The Sentry envelope fixtures moved to `tools/test-fixtures/sentry-envelopes/`.

Date: 2026-12-11. Windows 11 Pro 10.0.26300, Rust 1.100.0 (MSVC), Slint `=1.19.0` (winit backend, software renderer, selected as in `apps/senvakara/src/platform.rs`), `windows` 0.62.2, `notify-rust` 4.19.0 (→ `tauri-winrt-notification` 0.8.1). Spike crate: `tools/spikes/mon-04-tray/` (own `[workspace]`, not a member).

Pass line (`docs/TASKS.md`): a throw-away app closes to the tray, comes back, quits from the menu, stays single-instance, shows a notification and reacts to a click on it; the crate's licence and the application identity Windows needs are recorded.

**Result: go for the tray and for toasts. Use WinRT through the `windows` crate with a COM activator, not `notify-rust`.** Everything that needs no click was observed. Every click (tray menu, X button, toast) waits for the owner's run (checklist below).

Labels used below: **observed** (I ran it and read the log), **source/docs** (read only), **owner** (needs a click, waits for the owner's run).

## What was run

Build (Git Bash, from `tools/spikes/mon-04-tray`):

```sh
CARGO_TARGET_DIR=D:/LAIN-LAIN/code/senvakara/target/mon-spikes CARGO_INCREMENTAL=0 cargo build --release
```

Debug builds (`cargo build`, same variables) were used for most runs. `cargo clippy --release` passes with no warning. The app appends every event, with a local timestamp and the pid, to `tools/spikes/mon-04-tray/mon04-events.log` (git-ignored). My runs are kept in `mon04-events.agent-run-2026-12-11.log` (also ignored). Every run of mine used `--hidden` (no window), or ran on a private desktop object (`--hidden-desktop`), and logged the foreground pid: it stayed the owner's (20888) throughout.

| Run | Command (exe = `target/mon-spikes/{debug,release}/spike-mon-04-tray.exe`) | What it checks |
|---|---|---|
| A | `--hidden --notify-after 2 --severity-every 3 --quit-after 14`, at +5 s a second `--hidden` | tray, mark changes, unregistered toast, second launch, quit |
| S1–S6, S9, S10 | same kind, one variable at a time, through `run-scenario.ps1` (PowerShell `Start-Process -NoNewWindow`, own `MON04_INSTANCE_SUFFIX` per run) | exit, `Dismissed`, `notify-rust` |
| S7 | `--hidden-desktop --window-selftest` | show, close (WM_CLOSE to the app's own window), reopen, quit, on a private desktop |
| COM A/B | `--register` (test CLSID), then `--com-selftest "app=web-1&alert=disk-full-79&selftest=1"` with no instance, and again with one running | activation after exit and while running |
| Release | `--hidden --notify-after 1 --severity-every 2 --quit-after 8`, a second `--hidden` at +3 s | the release binary |
| Cleanup | `--unregister` for each CLSID used, then `reg query` of each key | nothing left in the registry |

## What was seen, per pass-line item

| Item | Result | Label |
|---|---|---|
| Tray icon appears with winit + software renderer | Slint's message-only window `SlintSystemTrayWindow` exists and `Shell_NotifyIconGetRect` returns a rectangle 1 s after `tray.show()` in every run (e.g. `RECT { left: 2217, top: 1392, right: 2249, bottom: 1440 }`) | observed |
| Icon and tooltip change at runtime | Setting the `mark` image and `status` text every 2–3 s: the icon stays registered after each change (probe Ok). That the picture and the tooltip text visibly change | observed / **owner** |
| Close hides the window, process keeps running | S7 on the private desktop: `close requested -> hide to tray`, then `slint is_visible=false IsWindowVisible=Some(false) (process alive)`; the loop kept running with no visible window and no tray icon (the tray cannot register from a private desktop) | observed (via WM_CLOSE posted by the app to itself; the X button itself: **owner**) |
| Open shows it again | S7: the reopen step, which takes the same code path as tray Open, gives `IsWindowVisible=Some(true)` | observed (the menu click: **owner**) |
| Bring to front | On the private desktop `has_focus=false`, foreground pid 0, as expected there. On the real desktop after a click or a second launch: the log records `winit has_focus` and the foreground pid 500 ms after showing | **owner** |
| Quit ends the process and removes the icon | `--quit-after` and pipe `quit` take the same path as tray Quit (`quit_event_loop`). After the tray is dropped the shell has no icon: `Shell_NotifyIconGetRect` for the old hwnd → `Err(0x80004005)`, the process exits within ~10 ms (with the cleanup below) | observed (the menu click: **owner**) |
| Single instance | A second launch finds the mutex, writes to the first instance's pipe and exits: `second instance: sent "ping" ... Ok(())`, first logs `pipe: second instance seen, message="ping"` (same millisecond) | observed |
| Second launch brings back a hidden window | The non-`--hidden` second launch sends `show` after `AllowSetForegroundWindow(ASFW_ANY)`; the first calls `show()` + `focus_window()` | code in place; result **owner** |
| A toast is shown | `ToastNotifier.Show` Ok; Action Center history for the AUMID grows by one per toast (1 → 11 over the runs) | observed |
| Click on the toast reaches the app with an argument | Activation path proven without the shell: `CoCreateInstance` of the registered activator + `Activate("app=web-1&alert=disk-full-79&selftest=1")`. With no instance: COM started `"<exe>" -ToastActivated ... -Embedding` from svchost (DcomLaunch), the class registered, `COM Activate aumid="Senvakara.Spike.Mon04" args="app=web-1&alert=disk-full-79&selftest=1"` arrived 110 ms after process start, client done in 1.8 s. With an instance running: delivered in-process in ~30 ms, no new process. A real click on a toast | observed (COM path) / **owner** (real click) |
| Licence of the crate | Table below | source |
| Application identity | Section below | source/docs + observed |

## Findings

1. **`SystemTrayIcon` needs nothing extra.** It is in Slint's default features (`system-tray`, `slint-1.19.0/Cargo.toml:123-131`); the app uses default features, so it is already compiled in. The Windows backend is plain `Shell_NotifyIconW` on a message-only window pumped by the winit loop (`i-slint-core-1.19.0/items/system_tray/windows.rs:120-149`: `CreateWindowExW` with `HWND_MESSAGE`, then `NIM_ADD`); it does not involve the renderer, so the software renderer is irrelevant to it. Without the feature a `dummy` backend is used silently (`items/system_tray.rs:33-52`).
2. **How it is declared.** A top-level component `inherits SystemTrayIcon` with one `Menu` child (`MenuItem`, nested `Menu`, `MenuSeparator`; no `for` around the Menu; `Timer` allowed); keyboard shortcuts in it are ignored; it does not share globals with the window (`i-slint-compiler-1.19.0/builtin_elements.rs:4241-4433`; docs: https://releases.slint.dev/1.19.0/docs/slint/reference/window/systemtrayicon/). The spike's declaration is `ui/app.slint` (`Tray`).
3. **Icon and tooltip at runtime.** `icon`, `tooltip` and `visible` have property trackers that call `NIM_MODIFY` on change (`items/system_tray.rs:244-340`, `windows.rs:197-242`). `title` has no effect on Windows. The menu is rebuilt when a property it reads changes (`system_tray.rs:145-205`). The icon re-adds itself after an Explorer restart (`TaskbarCreated`, `windows.rs:307-316`, source only).
4. **Left vs right click.** Left button up → `clicked` callback; right button up or `WM_CONTEXTMENU` → native popup menu at the cursor, after `SetForegroundWindow` on the tray's hidden window, as Windows requires for menus (`windows.rs:289-346`; doc table `builtin_elements.rs:4262-4270`).
5. **Event loop.** A visible `SystemTrayIcon` keeps `run_event_loop()` alive on its own (`slint-1.19.0/lib.rs:250-263`). The spike uses `run_event_loop_until_quit()` (`lib.rs:265-278`) so the loop also survives a tray that failed to register (observed on the private desktop: no tray, window closed, loop alive). The real app calls `ui.run()` today (`apps/senvakara/src/main.rs:164`), which ends when the window hides; it must change to `show()` + `run_event_loop_until_quit()` + `quit_event_loop()` from Quit.
6. **Exit hangs unless COM is cleaned up (surprise).** With a toast shown, the process logged its last line but did not finish exiting: it kept the mutex and the pipe and its image file locked, `taskkill /F` answered "no running instance", the task list kept it. One such process cleared after ~3–4 min, two others (pids 15116, 8220) were still listed 25+ min later. Reproduced on purpose (S4, `MON04_SKIP_COM_CLEANUP`). With, after the loop, the pipe listener stopped, the shown `ToastNotification` objects released, `CoRevokeClassObject` and `CoUninitialize` before `main` returns, every run (S1, S2, S3, S5, S6, S7, S9, S10, COM B, release) exited at once. Which of the three steps matters was not narrowed down. A stuck process also kept its class registration: `CoCreateInstance` of that CLSID then hung (60 s and 15 s, client stopped); a fresh CLSID worked at once. So a crashed or stuck instance can block toast activation until it is gone.
7. **Toasts without a registered identity.** With the AUMID `Senvakara.Spike.Mon04` not registered anywhere, `Show` succeeded and the toast reached Action Center history, but the first `Setting` call failed (`0x80070490 Element not found`) and no `Dismissed` event ever came (24 s watched). With `HKCU\Software\Classes\AppUserModelId\Senvakara.Spike.Mon04` present, `Dismissed` came with reason 2 (`TimedOut`) 6.7 s after `Show`, i.e. the banner was shown and timed out. How the name and icon look: **owner**.
8. **Windows writes its own key** `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\<AUMID>` (`LastNotificationAddedTime`, `PeriodicNotificationCount`) once toasts of a registered AUMID were shown. `--unregister` removes it too.
9. **`notify-rust` on Windows** is a thin wrapper of `tauri-winrt-notification` (`notify-rust-4.19.0/Cargo.toml:163-165`, `src/windows.rs`). It falls back to PowerShell's AUMID when `app_id` is not set (`notify-rust-4.19.0/src/windows.rs:76-79`, `Toast::POWERSHELL_APP_ID`), writes no `launch` attribute (`tauri-winrt-notification-0.8.1/src/lib.rs` `create_template` from line 553; the word `launch` does not occur in the file), so a body click reports `NotificationResponse::Default` with no argument, registers no COM activator, and `wait_for_action` blocks one thread per toast until it is clicked or closed. Observed: shown (history +1); `wait_for_action="__closed"` after the toast timed out under the registered identity; nothing at all while unregistered. The alert id survives only in the waiting closure, so a click after the process ended cannot name the alert. With the identity registered, the shell would send such a click to our COM activator anyway, with empty arguments (reasoning from the registry layout, not observed).
10. **WinRT through `windows`** gives what the feature needs: a `launch` argument per toast (`app=web-1&alert=disk-full-N`), `activationType="foreground"`, in-process `Activated`/`Dismissed`/`Failed` events, `ToastNotifier.Setting` (Enabled / disabled for app, user, group policy) and `History.GetHistoryWithId` (`src/toast.rs`). The `windows` 0.62 crate is already linked by Slint's tray (`i-slint-core-1.19.0/Cargo.toml:490`), so this adds features, not crates. `#[implement]` needs `windows-core` as a direct dependency (it expands to `::windows_core` paths; already in the tree).
11. **Click after exit needs the COM activator.** Action Center keeps toasts for days and the app may not run; Win32 apps need a COM server implementing `INotificationActivationCallback` and a CLSID pointing at the exe (https://learn.microsoft.com/en-us/previous-versions/windows/desktop/win32_tile_badge_notif/respond-to-toast-activations, sections "Creating a shortcut", "Registering a COM activator"). For unpackaged apps the Windows App SDK does this with registry values only, no shortcut: `HKCU\Software\Classes\AppUserModelId\<AUMID>` with `DisplayName`, `IconUri`, `CustomActivator` = CLSID, and `HKCU\Software\Classes\CLSID\<CLSID>\LocalServer32` = `"<exe>" ----AppNotificationActivated:` (`microsoft/WindowsAppSDK` `dev/AppNotifications/AppNotificationUtility.cpp`, `RegisterAssets` and `RegisterComServer`, MIT; "For unpackaged apps, `Register()` automatically sets up the COM server registration": `app-notifications-console.md` in MicrosoftDocs/windows-dev-docs). The spike writes the same layout itself and COM activation worked from it (observed above). Notifications are not supported for elevated apps (MS quickstart, note under "Send a local app notification").
12. **Protocol activation** (`activationType="protocol"` + a URL scheme) would also survive exit without COM (schema: `app-notifications-schema.md` "ToastActivationType"; cargo-packager can register schemes, `installer.nsi:504-507`), but it opens a URI entry point any web page can call. Not recommended.

## Licence table

Method as `tools/licenses/gen-notices.mjs`: `cargo tree -e normal --target x86_64-pc-windows-msvc` and the `license` field, compared with `cargo tree -p senvakara` of the main workspace.

| Option | Crates it adds to `senvakara.exe` | Licence |
|---|---|---|
| WinRT via `windows` (recommended) | none: `windows` 0.62.2, `windows-core` 0.62.2, `windows-collections`/`-future`/`-numerics`/`-link`/`-result`/`-strings`/`-threading`, `windows-implement` 0.60.2, `windows-interface` 0.59.3 are already in the app's tree; only more features of `windows` | MIT OR Apache-2.0 |
| `notify-rust` 4.19.0 | `notify-rust` 4.19.0, `tauri-winrt-notification` 0.8.1, `windows-version` 0.1.7 (its `log`, `thiserror` 2, `windows` 0.62.2 are already in) | all MIT OR Apache-2.0 |

Both are compatible with Apache-2.0. Repositories: https://github.com/hoodie/notify-rust, https://github.com/tauri-apps/winrt-notification, https://github.com/microsoft/windows-rs.

## Application identity: the answer

- **AUMID.** Use the packager identifier `dev.senvakara.desktop` (`apps/senvakara/Cargo.toml:48`, also the single-instance lock name, `crates/app/src/instance.rs:42, 120`). cargo-packager 0.11.8's default NSIS template already stamps it on the Start menu and desktop shortcuts: `ApplicationID::Set "...\${PRODUCTNAME}.lnk" "${IDENTIFIER}"` (`cargo-packager-0.11.8/src/package/nsis/installer.nsi:662-670`). It does not set `ToastActivatorCLSID` on the shortcut. The app calls `SetCurrentProcessExplicitAppUserModelID` with the same id at start (the spike does; Ok).
- **What the app writes, per user, no admin** (on enabling desktop notifications, and again at start when the exe path changed): `HKCU\Software\Classes\AppUserModelId\dev.senvakara.desktop` → `DisplayName` = `Senvakara` (REG_EXPAND_SZ), `IconUri` = path of a PNG shipped beside the exe (REG_EXPAND_SZ), `CustomActivator` = the app's fixed CLSID (REG_SZ); `HKCU\Software\Classes\CLSID\{CLSID}\LocalServer32` (default) = `"<path>\senvakara.exe" -ToastActivated` (COM appends `-Embedding`). This works the same for the installer and for a portable zip; for the zip the path is wherever it was unpacked, hence the rewrite when it moves.
- **What the installer must do:** ship the PNG for `IconUri` as a resource (as `THIRD_PARTY_NOTICES.md` is shipped today); keep the default shortcut (already carries the AUMID). On uninstall, delete the two keys above and `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\dev.senvakara.desktop`: the 0.11.8 template has no hook for that, so either a custom `template` (`NsisConfig.template`, `cargo-packager-0.11.8/src/config/mod.rs:1174-1178`) or the app removes them when notifications are turned off, and an uninstall without that leaves the keys behind (a dangling `LocalServer32` that points at a deleted exe).
- **The app at launch:** `-ToastActivated` means "COM started me for a click": start hidden, register the class object at once (`CoRegisterClassObject`, `REGCLS_MULTIPLEUSE`, STA on the UI thread), wait for `Activate`, then open the window at the alert named in the argument. If another instance is already running, COM delivers to that one (observed), so this path only runs when none is.
- **Spike keys (all removed at the end, verified with `reg query`):** `HKCU\Software\Classes\AppUserModelId\Senvakara.Spike.Mon04`; `HKCU\Software\Classes\CLSID\{5E1F0B7A-3C2D-4E8B-9A41-6D0C2B7F9E13}`, `{A3C1D2E4-5B6F-4A7B-8C9D-0E1F2A3B4C5D}` (test), `{7D2B4E61-9A3C-4F85-B1E0-3C6A8D52F947}` (current default, for the owner's run); `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\Senvakara.Spike.Mon04` (made by Windows).

## Manual checklist for the owner

PowerShell, release build (no console window, also when COM starts it):

```powershell
$exe = 'D:\LAIN-LAIN\code\senvakara\target\mon-spikes\release\spike-mon-04-tray.exe'
& $exe --register; & $exe --severity-every 5
```

1. The window "Senvakara spike MON-04 pid …" opens. Hover the tray icon (maybe under the ^ overflow): the dot changes green → amber → red every 5 s and the tooltip text with it.
2. Close the window with X: it disappears, the tray icon stays.
3. Left-click the tray icon: the window comes back in front. Close it with X again.
4. Run `& $exe` again in the terminal: the hidden window comes back in front. Close it with X.
5. Right-click the tray icon: the menu shows Open, Show a test notification, Quit. Choose "Show a test notification": a toast "web-1: disk nearly full" appears. Note the app name and icon on it. Click the toast body: the window comes to front.
6. Show another notification from the menu and click its "Open alert" button.
7. Show a third one and do not click it; when it has gone to the notification centre, choose Quit in the tray menu: the icon disappears.
8. Open the notification centre (Win+N) and click the third toast: the app starts by itself and opens its window. Quit it from the tray.
9. Run `& $exe --unregister` and send `tools/spikes/mon-04-tray/mon04-events.log`.

What the log should show: 2 `close requested`; 3 `window shown (tray Open or tray left click)`; 4 `pipe: second instance seen, message="show"` and `window shown (second launch)`; 5 and 6 `activated` with `args="app=web-1&alert=disk-full-N…"` (in-process `Activated` event, `COM Activate`, or both: which one fires for a click while the app runs is one of the open questions), followed by `window 500 ms after show: winit has_focus=… foreground pid=…`; 7 `tray Quit chosen`; 8 a new pid `started args=["-ToastActivated", …, "-Embedding"]` and `COM Activate … args="app=web-1&alert=disk-full-…&toast=…"`.

## Decision (recommended)

1. **Tray lifecycle.** A `Tray` component `inherits SystemTrayIcon` beside `MainWindow`, created at start only when "Keep running in the tray" is on, with menu Open / Quit (plus what Phase 4 needs), `clicked` = Open, `icon` bound to the worst open alert's mark and `tooltip` to a one-line status. `on_close_requested` returns `HideWindow` when the setting is on and quits otherwise. `main` changes from `ui.run()` to `show()` (skipped for start-in-tray and `-ToastActivated`) + `run_event_loop_until_quit()`; Quit calls `quit_event_loop()`. After the loop, in this order: drop the tray, stop the pipe listener, release toast objects, `CoRevokeClassObject`, `CoUninitialize`, then the existing shutdown steps. The exit hang (finding 6) makes this order a requirement, with a test that the process ends.
2. **Single instance.** Keep the mutex in `crates/app/src/instance.rs`; add a named pipe owned by the first instance (`FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`, an explicit DACL for the current user, which the spike did not set, 4 KiB cap, fixed verbs only: `show`, `activate <args>`). A second launch calls `AllowSetForegroundWindow(ASFW_ANY)`, sends `show` and exits.
3. **Notifications.** WinRT toasts through the `windows` crate (no new crate), each toast with a `launch` argument naming app and alert, plus a COM activator for clicks after exit. Arguments from `Activate` and from the pipe are untrusted input: parse to known ids, never to paths or commands. Do not add `notify-rust`.
4. **Identity and installer.** As in the section above: AUMID `dev.senvakara.desktop`, per-user registry written by the app, PNG shipped for `IconUri`, cleanup of the three keys on disable and in the uninstaller (custom NSIS template or accepted leftovers: owner's choice).

ADR-045 can move from "details proposed" to accepted with these details once the owner's run confirms checklist steps 5 and 8.

## Not checked here

- Every real click: tray menu, left click, X button, toast body and button, Action Center after exit (owner's checklist). Whether a click while the app runs fires the in-process `Activated` event, the COM activator, or both.
- How the toast looks without and with the registered identity (name, icon), and whether the window really comes to front after a toast click or a second launch (foreground rights).
- Focus Assist / Do not disturb, and toasts while a full-screen app runs.
- Which of the three cleanup steps fixes the exit hang, why the stuck processes could not be ended, and whether release builds hang the same way without cleanup (the repro was a debug build).
- An installed build: the NSIS shortcut AUMID was read in the template, not seen in a real install; no uninstall run.
- Explorer restart (`TaskbarCreated` re-add), DPI of the 32×32 mark, the overflow area, multiple monitors.
- Linux (`StatusNotifierItem`) and macOS.
- An explicit pipe DACL (the spike uses the default one).

## Left behind

- Two of my debug runs (pids 15116 and 8220) were still listed by `tasklist` at the end, in the stuck-exit state of finding 6: `taskkill /F` answers "no running instance", .NET reports them as ended, no window and no tray icon. They go at sign-out at the latest. Their images were renamed so the build could continue: `target/mon-spikes/debug/spike-mon-04-tray.stale-15116.exe`, `.stale-8220.exe` (under the ignored `target/`). An orphaned console host of the second one (`conhost.exe` pid 2024, started by my PowerShell call together with it) closes with it.
- No registry key of the spike remains.
