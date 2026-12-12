//! Running behind a tray icon (MON-IMPL-31, ADR-045) and the desktop notifications of alerts
//! (MON-IMPL-33).
//!
//! With "Keep running in the tray" on (Monitoring, Alerts, Notifications; off until the user
//! turns it on), closing the window hides it and the app stays behind a tray icon with Open
//! and Quit; a left click on the icon is Open. With it off there is no icon and closing ends
//! the app. Starting Senvakara a second time shows the window of the one that runs.
//!
//! A hidden window counts as off screen: Monitoring and Workflows Watch stop what they read
//! for the screen, every remembered sudo password is forgotten (ADR-037), and the backend is
//! told so its background mode may start. Sessions in tabs stay open, as behind a minimised
//! window. Quit runs the same shutdown as closing did before: `main` ends every session after
//! the event loop.
//!
//! Not built: an activator for a notification clicked after the app has ended (ADR-045). It
//! needs COM calls that are `unsafe`, which this crate does not hold. Such a click opens
//! nothing; the alert is in the inbox at the next start.
//!
//! Threads: everything here runs on the UI thread. The tray, a notification and a second
//! launch report on other threads and only queue a call.

mod lifecycle;
mod notices;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint::{CloseRequestResponse, ComponentHandle};
use tokio::sync::mpsc::UnboundedSender;

use crate::platform::{bring_to_front, second_launch_name, SecondLaunch, Toasts};
use crate::{App, MainWindow, Tray};

use self::lifecycle::{Effect, Lifecycle};
use self::notices::Ledger;

#[derive(Default)]
pub(crate) struct State {
    life: Cell<Lifecycle>,
    /// The tray icon, while "Keep running in the tray" is on.
    icon: RefCell<Option<Tray>>,
    /// Open alerts over every app, for the icon's tooltip.
    open_alerts: Cell<u32>,
    /// Tells the backend, in order, that the window was hidden (true) or shown again.
    hidden: RefCell<Option<UnboundedSender<bool>>>,
    second: RefCell<Option<SecondLaunch>>,
    toasts: RefCell<Option<Toasts>>,
    ledger: RefCell<Ledger>,
}

/// What the tray icon says under the pointer.
fn tooltip(open_alerts: u32) -> String {
    match open_alerts {
        0 => "Senvakara".to_string(),
        1 => "Senvakara: 1 open alert".to_string(),
        count => format!("Senvakara: {count} open alerts"),
    }
}

/// A second launch found the first: ask it to show its window. Blocking for up to a second;
/// called from `main` before any window exists.
pub(crate) fn hand_over(paths: &senvakara_app::AppPaths) -> bool {
    crate::platform::second_launch_show(&second_launch_name(&paths.data_dir))
}

impl App {
    pub fn init_tray(self: &Rc<Self>, ui: &MainWindow) {
        ui.window().on_close_requested({
            let app = self.clone();
            move || app.tray_close_requested()
        });

        // The backend hears "hidden" and "shown" in the order they happened, off this thread.
        let (hidden, mut changes) = tokio::sync::mpsc::unbounded_channel::<bool>();
        let backend = self.backend.clone();
        self.backend.rt.spawn(async move {
            while let Some(hidden) = changes.recv().await {
                let _ = backend.monitoring_set_window_hidden(hidden);
            }
        });
        *self.tray.hidden.borrow_mut() = Some(hidden);

        let name = second_launch_name(&self.backend.paths.data_dir);
        let second = SecondLaunch::listen(&self.backend.rt, name, || {
            let _ = slint::invoke_from_event_loop(|| {
                if let Some(app) = crate::app() {
                    app.tray_open();
                }
            });
        });
        *self.tray.second.borrow_mut() = Some(second);

        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_alert_settings() },
            |app, settings| {
                // Settings that cannot be read leave the tray off: closing ends the app.
                if let Ok(settings) = settings {
                    app.tray_keep_changed(settings.keep_in_tray);
                }
            },
        );
        self.init_notices();
    }

    /// Whether the window is hidden behind the tray icon or minimised: nothing is on screen.
    pub(crate) fn window_out_of_sight(&self) -> bool {
        self.tray.life.get().hidden()
            || self
                .ui
                .upgrade()
                .is_some_and(|ui| crate::platform::is_minimized(ui.window()))
    }

    fn tray_step(&self, step: impl FnOnce(&mut Lifecycle) -> Option<Effect>) -> Option<Effect> {
        let mut life = self.tray.life.get();
        let effect = step(&mut life);
        self.tray.life.set(life);
        effect
    }

    /// The user closed the window: hide it behind the tray icon, or end the app.
    fn tray_close_requested(self: &Rc<Self>) -> CloseRequestResponse {
        match self.tray_step(Lifecycle::close_requested) {
            Some(Effect::Hide) => self.tray_window_hidden(true),
            Some(Effect::Quit) => {
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
        CloseRequestResponse::HideWindow
    }

    /// Show the window in front: Open in the tray menu, a click on the icon or on a
    /// notification, a second launch. False when the app is on its way out.
    pub(crate) fn tray_open(self: &Rc<Self>) -> bool {
        let effect = self.tray_step(Lifecycle::open);
        if effect.is_none() {
            return false;
        }
        self.tray_raise();
        if effect == Some(Effect::Show) {
            self.tray_window_hidden(false);
        }
        true
    }

    fn tray_raise(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let _ = ui.show();
        // After the event, so the window exists on screen when it asks for the front.
        let ui = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            if let Some(ui) = ui.upgrade() {
                bring_to_front(ui.window());
            }
        });
    }

    /// Quit in the tray menu: leave the event loop; `main` then ends every session.
    fn tray_quit(&self) {
        if self.tray_step(Lifecycle::quit) == Some(Effect::Quit) {
            let _ = slint::quit_event_loop();
        }
    }

    /// The window went behind the tray icon or came back: tell the backend, and let the
    /// sections stop or start what they read for the screen.
    fn tray_window_hidden(self: &Rc<Self>, hidden: bool) {
        if let Some(changes) = self.tray.hidden.borrow().as_ref() {
            let _ = changes.send(hidden);
        }
        let app = self.clone();
        // After the event, so the window's new state is settled.
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            if hidden {
                // No sudo password outlives the window (ADR-037), and an edit is written.
                app.workflows_flush();
                app.workflows_closed();
            }
            app.workflows_watch_sync();
            app.monitoring_sync();
        });
    }

    /// "Keep running in the tray" was read or changed: make the icon or take it away.
    pub(crate) fn tray_keep_changed(self: &Rc<Self>, keep: bool) {
        let has_icon = self.tray.icon.borrow().is_some();
        let keep = match (keep, has_icon) {
            (true, false) => self.tray_icon_make(),
            (false, true) => {
                if let Some(icon) = self.tray.icon.borrow_mut().take() {
                    let _ = icon.hide();
                }
                false
            }
            (keep, _) => keep,
        };
        if self.tray_step(|life| life.set_keep(keep)) == Some(Effect::Show) {
            self.tray_raise();
            self.tray_window_hidden(false);
        }
    }

    /// Make the tray icon. False when the system gave none: closing then ends the app, as if
    /// the setting were off.
    fn tray_icon_make(self: &Rc<Self>) -> bool {
        let icon = match Tray::new() {
            Ok(icon) => icon,
            Err(error) => {
                senvakara_app::logging::warn(&format!("tray: no icon: {error}"));
                return false;
            }
        };
        icon.set_status(tooltip(self.tray.open_alerts.get()).into());
        icon.on_open({
            let app = self.clone();
            move || {
                app.tray_open();
            }
        });
        icon.on_quit({
            let app = self.clone();
            move || app.tray_quit()
        });
        if icon.show().is_err() {
            return false;
        }
        *self.tray.icon.borrow_mut() = Some(icon);
        true
    }

    /// The number of open alerts changed: the tray icon says it.
    pub(crate) fn tray_alerts_changed(&self, open_alerts: u32) {
        self.tray.open_alerts.set(open_alerts);
        if let Some(icon) = self.tray.icon.borrow().as_ref() {
            icon.set_status(tooltip(open_alerts).into());
        }
    }

    /// The event loop has ended: the icon goes, nobody listens for a second launch, the
    /// notification objects are released, and the backend stops every monitoring read for
    /// good. Blocking for the moment a notification being shown takes.
    pub(crate) fn tray_exit(&self) {
        if let Some(icon) = self.tray.icon.borrow_mut().take() {
            let _ = icon.hide();
        }
        if let Some(second) = self.tray.second.borrow_mut().take() {
            second.stop();
        }
        self.tray.hidden.borrow_mut().take();
        if let Some(mut toasts) = self.tray.toasts.borrow_mut().take() {
            toasts.stop();
        }
        self.backend.monitoring_quit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tray_icon_counts_the_open_alerts() {
        assert_eq!(tooltip(0), "Senvakara");
        assert_eq!(tooltip(1), "Senvakara: 1 open alert");
        assert_eq!(tooltip(12), "Senvakara: 12 open alerts");
    }
}
