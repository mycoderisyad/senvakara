//! Senvakara desktop app, native Slint UI (ADR-023).
//!
//! Home (the inventory and its sections) plus session tabs. A tab holds one session, a
//! workspace of up to four sessions, or a run. Every session view takes its data as a struct
//! and names its session in callbacks, so the same view can be on screen more than once.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod confirm;
mod desktop;
mod device;
mod drops;
mod files;
mod hostform;
mod input;
mod inventory;
mod jobs;
mod keychain;
mod launcher;
mod logcat;
mod mirror;
mod monitoring;
mod palette;
mod pane;
mod platform;
mod present;
mod rdp;
mod run;
mod settings;
mod state;
mod tabs;
mod term;
mod tray;
mod wireless;
mod workflows;
mod workspace;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint::{ComponentHandle, VecModel};

pub use crate::confirm::{Pending, Question};
pub use crate::pane::{Pane, Place};
use crate::platform::select_backend;
use crate::state::{app, notifier, App, APP};

slint::include_modules!();

fn main() -> anyhow::Result<()> {
    let paths = senvakara_app::AppPaths::resolve()?;
    // One instance per data folder: a second one (this app or the old Tauri one) would reset
    // device states under the first.
    let _instance = match senvakara_app::single_instance(&paths) {
        Ok(guard) => Some(guard),
        Err(senvakara_app::InstanceError::AlreadyRunning) => {
            // The one that runs shows its window, also from behind its tray icon.
            if !tray::hand_over(&paths) {
                eprintln!("Senvakara is already running.");
            }
            return Ok(());
        }
        Err(_) => None,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let backend = senvakara_app::App::start(paths, runtime.handle().clone())?;

    select_backend()?;
    let ui = MainWindow::new()?;
    let app = Rc::new(App {
        backend,
        inv: inventory::State::default(),
        hosts: hostform::State::default(),
        keys: keychain::State::default(),
        drops: platform::FileDrops::default(),
        files: files::State::default(),
        dev: device::State::default(),
        jobs: jobs::State::default(),
        wifi: wireless::State::default(),
        ws: workspace::State::default(),
        wf: workflows::State::default(),
        mon: monitoring::State::default(),
        tray: tray::State::default(),
        settings: settings::State::default(),
        palette: palette::State::default(),
        launcher: launcher::State::default(),
        rdp: rdp::State::default(),
        ui: ui.as_weak(),
        tabs: Rc::new(VecModel::default()),
        sessions: RefCell::new(Vec::new()),
        active: Cell::new(-1),
        next_id: Cell::new(1),
        grid: Cell::new((100, 30)),
        focus_term: Cell::new(0),
        pending: RefCell::new(None),
        asks: Default::default(),
    });
    APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));

    let shell = ui.global::<Shell>();
    shell.set_tabs(app.tabs.clone().into());
    shell.on_new_session({
        let app = app.clone();
        move || app.launcher_open()
    });

    app.init_inventory(&ui);
    app.init_device_tools(&ui);
    app.init_jobs(&ui);
    app.init_wireless(&ui);
    app.init_host_form(&ui);
    app.init_keychain(&ui);
    app.init_file_drops(&ui);
    app.init_files(&ui);
    app.init_workspaces(&ui);
    app.init_workflows(&ui);
    app.init_monitoring(&ui);
    app.init_run(&ui);
    app.init_settings(&ui);
    app.init_palette(&ui);
    app.init_launcher(&ui);
    app.init_tray(&ui);
    ui.global::<Nav>().on_opened({
        let app = app.clone();
        move |section| app.section_opened(&section)
    });

    ui.global::<Confirm>().on_answered({
        let app = app.clone();
        move |accepted| app.answer(accepted)
    });
    shell.on_open_sftp({
        let app = app.clone();
        move || app.sftp_tab_open()
    });
    shell.on_select_tab({
        let app = app.clone();
        move |index| app.select(index)
    });
    shell.on_close_tab({
        let app = app.clone();
        move |index| app.request_close(index)
    });
    shell.on_shortcut({
        let app = app.clone();
        move |text, control, shift| app.shortcut(&text, control, shift)
    });

    let view = ui.global::<Term>();
    input::wire_terminal(&view, &app);
    let screen = ui.global::<Mirror>();
    input::wire_mirror(&screen, &app);
    let remote = ui.global::<Desktop>();
    input::wire_desktop(&remote, &app);
    app.init_rdp(&ui);
    let log = ui.global::<Logcat>();
    input::wire_logcat(&log, &app);

    // Benchmarks and UI tests need a known window size: SENVAKARA_WINDOW_SIZE=936x776.
    if let Some((width, height)) = std::env::var("SENVAKARA_WINDOW_SIZE")
        .ok()
        .and_then(|size| {
            size.split_once('x')
                .map(|(w, h)| (w.parse::<f32>(), h.parse::<f32>()))
        })
        .and_then(|(w, h)| Some((w.ok()?, h.ok()?)))
    {
        ui.window().set_size(slint::LogicalSize::new(width, height));
    }

    // Not `ui.run()`: with "Keep running in the tray" the loop outlives a hidden window. It
    // ends when the window is closed without that setting, or with Quit in the tray menu.
    ui.show()?;
    slint::run_event_loop_until_quit()?;
    let _ = ui.hide();

    // The tray icon goes, the notification objects are released (a process that kept them did
    // not end, MON-SPIKE-04), and background monitoring stops for good.
    app.tray_exit();

    // Monitoring reads no host once the window is gone (AGENTS rule 8).
    app.monitoring_exit();

    // A workflow edited in the last half second is still waiting for its save timer.
    app.workflows_flush_on_exit();
    // No sudo password outlives the window (ADR-037).
    app.workflows_closed();
    // Close every session before the UI goes away so no shell is left behind.
    app.sessions.borrow_mut().clear();
    // A desktop session stops its x11vnc on the host before the app goes away.
    desktop::wait_closed(std::time::Duration::from_secs(4));
    APP.with(|slot| slot.borrow_mut().take());
    Ok(())
}
