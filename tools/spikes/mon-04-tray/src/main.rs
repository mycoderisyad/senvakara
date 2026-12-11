//! MON-SPIKE-04 throw-away app: tray icon with a menu, close to tray, single instance with a
//! hand-over from a second launch, and toast notifications whose click names an alert.
//! Record: tools/spikes/MON-SPIKE-04-tray-notifications.md. Every event is appended to
//! `mon04-events.log` beside Cargo.toml.
//!
//! Switches (all optional):
//!   --hidden              start in the tray only, no window (also what every agent run uses)
//!   --notify-after N      show a toast N s after start
//!   --notify-lib L        `winrt` (default) or `notify-rust`
//!   --severity-every N    every N s step the tray mark OK -> warn -> critical -> OK
//!   --quit-after N        quit by the same path as the tray's Quit, N s after start
//!   --window-selftest     show the window, close it via WM_CLOSE, open it again, quit
//!                         (run it only with --hidden-desktop)
//!   --hidden-desktop      run the rest of the command line on a private desktop object
//!   --register            write the toast identity under HKCU and exit
//!   --unregister          remove it (and the key Windows adds for the AUMID) and exit
//!   --com-selftest ARGS   act like the shell on a toast click: CoCreateInstance the activator
//!                         and call Activate(ARGS); put `selftest=1` in ARGS so no window opens
//!   --instance-suffix S   own mutex/pipe names for a test run (also MON04_INSTANCE_SUFFIX)
//!   --clsid {GUID}        own activator class id for a test run (also MON04_CLSID)
//!   -ToastActivated       added by COM when a toast is clicked after this program ended
//!
//! The pipe also takes the word `quit`, which ends the running instance like tray Quit.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod desktop;
mod ident;
mod instance;
mod log;
mod toast;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use slint::{ComponentHandle, Rgba8Pixel, SharedPixelBuffer, Timer};

use crate::log::{event, foreground_pid};

slint::include_modules!();

pub const AUMID: &str = "Senvakara.Spike.Mon04";
pub const DEFAULT_CLSID: &str = "{7D2B4E61-9A3C-4F85-B1E0-3C6A8D52F947}";

/// The activator's class id. `MON04_CLSID` (or `--clsid`) gives a test run a fresh one.
pub fn clsid_str() -> String {
    std::env::var("MON04_CLSID").unwrap_or_else(|_| DEFAULT_CLSID.into())
}

pub fn clsid() -> windows::core::GUID {
    let s = clsid_str();
    windows::core::GUID::try_from(s.trim_matches(|c| c == '{' || c == '}'))
        .unwrap_or(windows::core::GUID::from_u128(0x7D2B4E61_9A3C_4F85_B1E0_3C6A8D52F947))
}

#[derive(Default, Debug)]
struct Args {
    hidden: bool,
    notify_after: Option<u64>,
    notify_lib: Option<String>,
    severity_every: Option<u64>,
    quit_after: Option<u64>,
    window_selftest: bool,
    hidden_desktop: bool,
    register: bool,
    unregister: bool,
    com_launch: bool,
    com_selftest: Option<String>,
    instance_suffix: Option<String>,
    clsid: Option<String>,
    rest_after_hidden_desktop: Vec<String>,
}

fn parse_args() -> Args {
    let all: Vec<String> = std::env::args().skip(1).collect();
    let mut a = Args::default();
    let mut it = all.iter().enumerate();
    let num = |v: Option<(usize, &String)>| v.and_then(|(_, s)| s.parse().ok());
    while let Some((i, arg)) = it.next() {
        match arg.as_str() {
            "--hidden" => a.hidden = true,
            "--notify-after" => a.notify_after = num(it.next()),
            "--notify-lib" => a.notify_lib = it.next().map(|(_, s)| s.clone()),
            "--severity-every" => a.severity_every = num(it.next()),
            "--quit-after" => a.quit_after = num(it.next()),
            "--window-selftest" => a.window_selftest = true,
            "--hidden-desktop" => {
                a.hidden_desktop = true;
                a.rest_after_hidden_desktop = all[i + 1..].to_vec();
                break;
            }
            "--register" => a.register = true,
            "--unregister" => a.unregister = true,
            "--com-selftest" => a.com_selftest = it.next().map(|(_, s)| s.clone()),
            "--instance-suffix" => a.instance_suffix = it.next().map(|(_, s)| s.clone()),
            "--clsid" => a.clsid = it.next().map(|(_, s)| s.clone()),
            ident::COM_ARG => a.com_launch = true,
            // COM may add -Embedding as well.
            _ => {}
        }
    }
    a
}

fn main() {
    let args = parse_args();
    event(format!(
        "started args={:?} foreground pid={}",
        std::env::args().skip(1).collect::<Vec<_>>(),
        foreground_pid()
    ));

    if let Some(suffix) = &args.instance_suffix {
        // Edition 2021: set_var is safe; nothing else reads the environment concurrently yet.
        std::env::set_var("MON04_INSTANCE_SUFFIX", suffix);
    }
    if let Some(clsid) = &args.clsid {
        std::env::set_var("MON04_CLSID", clsid);
    }
    if args.hidden_desktop {
        if let Err(e) = desktop::run_child(&args.rest_after_hidden_desktop) {
            event(format!("hidden-desktop failed: {e}"));
        }
        return;
    }
    if args.register {
        let exe = std::env::current_exe().expect("exe path");
        let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(r"..\..\..\apps\senvakara\ui\icons\app.png");
        let icon = std::fs::canonicalize(&icon).unwrap_or(icon);
        // canonicalize adds the \\?\ prefix, which the shell does not need.
        let icon = std::path::PathBuf::from(
            icon.display().to_string().trim_start_matches(r"\\?\").to_string(),
        );
        let mut extra = std::env::var("MON04_INSTANCE_SUFFIX")
            .map(|s| format!(" --instance-suffix {s}"))
            .unwrap_or_default();
        if let Ok(c) = std::env::var("MON04_CLSID") {
            extra.push_str(&format!(" --clsid {c}"));
        }
        match ident::register(&exe, &icon, &extra) {
            Ok(lines) => lines.iter().for_each(|l| event(format!("registered {l}"))),
            Err(e) => event(format!("register failed: {e}")),
        }
        return;
    }
    if args.unregister {
        ident::unregister()
            .iter()
            .for_each(|l| event(format!("unregister {l}")));
        return;
    }

    // STA on the UI thread: winit initialises OLE there too, and the COM activator is called
    // through this thread's message loop.
    // SAFETY: first COM call on this thread.
    let hr = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        )
    };
    // SAFETY: plain call with a static string.
    let aumid_set = unsafe {
        windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(
            &windows::core::HSTRING::from(AUMID),
        )
    };
    event(format!("CoInitializeEx={hr:?} SetCurrentProcessExplicitAppUserModelID={aumid_set:?}"));

    if let Some(activation) = &args.com_selftest {
        let result = toast::com_selftest(activation);
        event(format!("com-selftest: CoCreateInstance + Activate({activation:?}) = {result:?}"));
        // SAFETY: balances CoInitializeEx; the proxy was released inside com_selftest.
        unsafe { windows::Win32::System::Com::CoUninitialize() };
        return;
    }

    let _guard = match instance::acquire() {
        Ok(guard) => guard,
        Err(instance::Refused::AlreadyRunning) => {
            // A launch by the person brings the window back; an agent run (--hidden) only pings.
            let message = if args.hidden { "ping" } else { "show" };
            if message == "show" {
                // The person just started this process, so it may hand the foreground on.
                // SAFETY: plain call; ASFW_ANY.
                let r = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(u32::MAX)
                };
                event(format!("second instance: AllowSetForegroundWindow(ASFW_ANY)={r:?}"));
            }
            let sent = instance::send(message);
            event(format!("second instance: sent {message:?} to the first: {sent:?}; exiting"));
            return;
        }
        Err(instance::Refused::Os(e)) => {
            event(format!("single-instance lock failed ({e}); running without it"));
            instance::Guard(windows::Win32::Foundation::HANDLE::default())
        }
    };

    if let Err(e) = run(args) {
        event(format!("error: {e}"));
    }
    if std::env::var_os("MON04_SKIP_COM_CLEANUP").is_none() {
        // SAFETY: balances the CoInitializeEx above on this thread; no COM object is used
        // after.
        unsafe { windows::Win32::System::Com::CoUninitialize() };
        event("CoUninitialize done");
    }
    event("returning from main");
}

fn select_backend() -> Result<(), slint::PlatformError> {
    // Same selection as apps/senvakara/src/platform.rs.
    let mut selector =
        slint::BackendSelector::new().with_winit_window_attributes_hook(|attributes| {
            attributes.with_theme(Some(slint::winit_030::winit::window::Theme::Dark))
        });
    if std::env::var_os("SLINT_BACKEND").is_none() {
        selector = selector
            .backend_name("winit".into())
            .renderer_name("software".into());
    }
    selector.select()
}

fn mark(level: u8) -> slint::Image {
    let (r, g, b) = match level {
        0 => (0x3f, 0xb9, 0x50),
        1 => (0xe3, 0xa0, 0x08),
        _ => (0xe5, 0x48, 0x4d),
    };
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(32, 32);
    for (i, p) in buf.make_mut_slice().iter_mut().enumerate() {
        let x = (i % 32) as f32 - 15.5;
        let y = (i / 32) as f32 - 15.5;
        let d = (x * x + y * y).sqrt();
        *p = if d <= 14.0 {
            Rgba8Pixel { r, g, b, a: 255 }
        } else {
            Rgba8Pixel { r: 0, g: 0, b: 0, a: 0 }
        };
    }
    slint::Image::from_rgba8(buf)
}

const LEVELS: [&str; 3] = ["all OK", "warning: web-1 disk 85 %", "critical: web-1 down"];

/// The message-only window Slint's Windows tray backend creates (class `SlintSystemTrayWindow`,
/// i-slint-core-1.19.0/items/system_tray/windows.rs) in this process.
fn tray_hwnd() -> Option<windows::Win32::Foundation::HWND> {
    use windows::core::w;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, HWND_MESSAGE,
    };
    let me = std::process::id();
    let mut after: Option<HWND> = None;
    loop {
        // SAFETY: read-only window lookups.
        let hwnd = unsafe {
            FindWindowExW(Some(HWND_MESSAGE), after, w!("SlintSystemTrayWindow"), None)
        }
        .ok()?;
        let mut pid = 0;
        // SAFETY: as above.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == me {
            return Some(hwnd);
        }
        after = Some(hwnd);
    }
}

/// Asks the shell where icon uID 1 of `hwnd` is: Ok only while the shell has that icon.
fn icon_rect(
    hwnd: windows::Win32::Foundation::HWND,
) -> windows::core::Result<windows::Win32::Foundation::RECT> {
    use windows::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
    let id = NOTIFYICONIDENTIFIER {
        cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    // SAFETY: asks the shell for the icon's rectangle; no input, no state change.
    unsafe { Shell_NotifyIconGetRect(&id) }
}

fn probe_tray() -> String {
    match tray_hwnd() {
        Some(h) => format!("hwnd={:?} Shell_NotifyIconGetRect={:?}", h.0, icon_rect(h)),
        None => "no SlintSystemTrayWindow in this process".into(),
    }
}

fn find_own_window(title: &str) -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    // SAFETY: read-only lookup on this thread's desktop.
    unsafe { FindWindowW(None, &windows::core::HSTRING::from(title)) }.ok()
}

fn is_window_visible(title: &str) -> Option<bool> {
    find_own_window(title).map(|h| {
        // SAFETY: read-only.
        unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(h) }.as_bool()
    })
}

struct Ui {
    window: MainWindow,
    tray: Tray,
    title: String,
    toasts: std::cell::Cell<u32>,
    lib: String,
}

impl Ui {
    fn note(&self, line: &str) {
        event(line);
        self.window.set_last_event(line.into());
    }

    /// Show the window and try to bring it forward. Only called after a person's action
    /// (tray Open, tray click, toast click, second launch) or inside --window-selftest on the
    /// private desktop.
    fn open(self: &Rc<Self>, why: &str) {
        let shown = self.window.show();
        use slint::winit_030::WinitWindowAccessor;
        self.window.window().with_winit_window(|w| {
            if w.is_minimized() == Some(true) {
                w.set_minimized(false);
            }
            w.focus_window();
        });
        self.note(&format!(
            "window shown ({why}): show()={shown:?} slint is_visible={} IsWindowVisible={:?}",
            self.window.window().is_visible(),
            is_window_visible(&self.title)
        ));
        let me = self.clone();
        Timer::single_shot(Duration::from_millis(500), move || {
            let focus = me
                .window
                .window()
                .with_winit_window(|w| w.has_focus());
            event(format!(
                "window 500 ms after show: winit has_focus={focus:?} foreground pid={} (self={})",
                foreground_pid(),
                std::process::id()
            ));
        });
    }

    fn notify(self: &Rc<Self>, sink: toast::Sink) {
        let n = self.toasts.get() + 1;
        self.toasts.set(n);
        let alert = toast::Alert {
            app: "web-1".into(),
            alert: format!("disk-full-{n}"),
            title: "web-1: disk nearly full".into(),
            body: format!("/var at 93 % (spike MON-04, toast {n}, {})", self.lib),
        };
        let result = if self.lib == "notify-rust" {
            toast::show_notify_rust(n, &alert, sink)
        } else {
            toast::show_winrt(n, &alert, sink).map_err(|e| e.to_string())
        };
        if let Err(e) = result {
            self.note(&format!("toast {n} failed to show: {e}"));
            return;
        }
        Timer::single_shot(Duration::from_secs(3), move || {
            event(format!(
                "toast {n}: Action Center history for {AUMID} after 3 s = {}",
                toast::history_count()
            ));
        });
    }
}

fn run(args: Args) -> Result<(), slint::PlatformError> {
    select_backend()?;
    let title = format!("Senvakara spike MON-04 pid {}", std::process::id());
    let window = MainWindow::new()?;
    window.set_window_title(title.clone().into());
    let tray = Tray::new()?;
    tray.set_mark(mark(0));
    tray.set_status(LEVELS[0].into());
    let ui = Rc::new(Ui {
        window,
        tray,
        title,
        toasts: std::cell::Cell::new(0),
        lib: args.notify_lib.clone().unwrap_or_else(|| "winrt".into()),
    });

    // Toast and COM callbacks arrive on other threads; they hop to the UI thread here.
    let sink: toast::Sink = Arc::new(|line: String| {
        let _ = slint::invoke_from_event_loop(move || {
            UI.with(|slot| {
                if let Some(ui) = slot.borrow().as_ref() {
                    ui.note(&line);
                    // A click on the body or the button means "open the app at this alert".
                    // `selftest=1` comes from --com-selftest: logged, never answered with a window.
                    let clicked = !line.contains("selftest=1")
                        && (line.contains("(in-process Activated event)")
                        || line.contains("COM Activate")
                        || line.contains("wait_for_action=\"default\""));
                    if clicked {
                        ui.open("toast click");
                    }
                } else {
                    event(line);
                }
            });
        });
    });
    UI.with(|slot| *slot.borrow_mut() = Some(ui.clone()));

    let cookie = match toast::register_activator(sink.clone()) {
        Ok(cookie) => {
            event(format!(
                "COM activator class object {} registered, cookie={cookie}",
                clsid_str()
            ));
            Some(cookie)
        }
        Err(e) => {
            event(format!("COM activator registration failed: {e}"));
            None
        }
    };
    if args.com_launch {
        event("launched by COM (-ToastActivated): waiting for Activate");
    }

    ui.window.window().on_close_requested({
        let ui = Rc::downgrade(&ui);
        move || {
            if let Some(ui) = ui.upgrade() {
                ui.note("close requested -> hide to tray (event loop keeps running)");
                let me = ui.clone();
                Timer::single_shot(Duration::from_millis(300), move || {
                    event(format!(
                        "after close: slint is_visible={} IsWindowVisible={:?} (process alive)",
                        me.window.window().is_visible(),
                        is_window_visible(&me.title)
                    ));
                });
            }
            slint::CloseRequestResponse::HideWindow
        }
    });
    ui.tray.on_open({
        let ui = Rc::downgrade(&ui);
        move || {
            if let Some(ui) = ui.upgrade() {
                ui.open("tray Open or tray left click");
            }
        }
    });
    ui.tray.on_quit(|| {
        event("tray Quit chosen -> quit_event_loop");
        let _ = slint::quit_event_loop();
    });
    let notify = {
        let ui = Rc::downgrade(&ui);
        let sink = sink.clone();
        move || {
            if let Some(ui) = ui.upgrade() {
                event("test notification requested from the UI");
                ui.notify(sink.clone());
            }
        }
    };
    ui.tray.on_notify(notify.clone());
    ui.window.on_notify(notify);

    let listener = instance::serve(|message| {
        event(format!("pipe: second instance seen, message={message:?}"));
        let _ = slint::invoke_from_event_loop(move || {
            UI.with(|slot| {
                if let Some(ui) = slot.borrow().as_ref() {
                    if message == "show" {
                        ui.open("second launch");
                    } else if message == "quit" {
                        ui.note("pipe said quit -> same path as tray Quit");
                        let _ = slint::quit_event_loop();
                    } else {
                        ui.note(&format!("second launch said {message:?}: window left as it is"));
                    }
                }
            });
        });
    });

    let mut timers = Vec::new();
    if let Some(s) = args.notify_after {
        let ui = Rc::downgrade(&ui);
        let sink = sink.clone();
        let t = Timer::default();
        t.start(slint::TimerMode::SingleShot, Duration::from_secs(s), move || {
            if let Some(ui) = ui.upgrade() {
                ui.notify(sink.clone());
            }
        });
        timers.push(t);
    }
    if let Some(s) = args.severity_every {
        let ui = Rc::downgrade(&ui);
        let level = std::cell::Cell::new(0usize);
        let t = Timer::default();
        t.start(slint::TimerMode::Repeated, Duration::from_secs(s), move || {
            if let Some(ui) = ui.upgrade() {
                let next = (level.get() + 1) % 3;
                level.set(next);
                ui.tray.set_mark(mark(next as u8));
                ui.tray.set_status(LEVELS[next].into());
                event(format!(
                    "tray mark set to level {next} ({}); tray probe: {}",
                    LEVELS[next],
                    probe_tray()
                ));
            }
        });
        timers.push(t);
    }
    if let Some(s) = args.quit_after {
        let t = Timer::default();
        t.start(slint::TimerMode::SingleShot, Duration::from_secs(s), || {
            event("--quit-after reached -> same path as tray Quit");
            let _ = slint::quit_event_loop();
        });
        timers.push(t);
    }
    if args.window_selftest {
        let steps: [(u64, &str); 4] = [(1, "show"), (3, "close"), (5, "reopen"), (7, "quit")];
        for (at, step) in steps {
            let ui = Rc::downgrade(&ui);
            let t = Timer::default();
            t.start(slint::TimerMode::SingleShot, Duration::from_secs(at), move || {
                let Some(ui) = ui.upgrade() else { return };
                match step {
                    "show" => ui.open("selftest"),
                    "close" => {
                        let hwnd = find_own_window(&ui.title);
                        event(format!("selftest: posting WM_CLOSE to own window {hwnd:?}"));
                        if let Some(h) = hwnd {
                            // SAFETY: posts to this process's own window.
                            let r = unsafe {
                                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                    Some(h),
                                    windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                                    windows::Win32::Foundation::WPARAM(0),
                                    windows::Win32::Foundation::LPARAM(0),
                                )
                            };
                            event(format!("selftest: PostMessageW(WM_CLOSE)={r:?}"));
                        }
                    }
                    "reopen" => ui.open("selftest reopen, the path tray Open takes"),
                    _ => {
                        event("selftest: quit by the path tray Quit takes");
                        let _ = slint::quit_event_loop();
                    }
                }
            });
            timers.push(t);
        }
    }

    if args.hidden || args.com_launch {
        event("start hidden: no window, tray only");
    } else {
        ui.open("normal start");
    }
    ui.tray.show()?;
    event("tray.show() called");
    {
        let t = Timer::default();
        t.start(slint::TimerMode::SingleShot, Duration::from_secs(1), || {
            event(format!("tray probe 1 s after start: {}", probe_tray()));
        });
        timers.push(t);
    }

    // Keeps running with no visible window even if the tray icon could not be created.
    slint::run_event_loop_until_quit()?;
    event("event loop ended");
    drop(timers);
    UI.with(|slot| slot.borrow_mut().take());
    let ui = Rc::try_unwrap(ui).ok();
    let probe_before = probe_tray();
    let saved = tray_hwnd();
    drop(ui);
    event(format!(
        "tray dropped; probe before drop: {probe_before}; probe after drop: {}; \
         Shell_NotifyIconGetRect for the old hwnd after drop: {}",
        probe_tray(),
        saved.map_or("no hwnd".into(), |h| format!("{:?}", icon_rect(h)))
    ));
    if std::env::var_os("MON04_KEEP_LISTENER").is_none() {
        event(format!("pipe listener: {}", instance::stop(listener)));
    } else {
        event("pipe listener left blocked in ConnectNamedPipe (MON04_KEEP_LISTENER)");
        std::mem::forget(listener);
    }
    if std::env::var_os("MON04_SKIP_COM_CLEANUP").is_some() {
        event("COM cleanup skipped (MON04_SKIP_COM_CLEANUP): toasts kept, class object kept");
        return Ok(());
    }
    event(format!("released {} shown toast(s)", toast::release_shown()));
    if let Some(cookie) = cookie {
        event(format!("CoRevokeClassObject={:?}", toast::revoke_activator(cookie)));
    }
    Ok(())
}

thread_local! {
    static UI: std::cell::RefCell<Option<Rc<Ui>>> = const { std::cell::RefCell::new(None) };
}
