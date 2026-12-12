//! The counts of alerts beside an app, in the All apps table and on the Monitoring entry of
//! the sidebar. They are read when the app starts, when the backend reports a transition and
//! after every action of the Alerts tab; never on a timer.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use senvakara_app::monitoring::AlertEvent;
use senvakara_app::{CoreError, Sink};
use slint::ComponentHandle;

use crate::{App, Monitoring};

use super::entries::{counts, Counts};

/// The sink of every alert transition. It runs on a backend thread: it only sets the flag
/// and, for the first event of a burst, queues one refresh on the UI thread.
fn sink(signal: &Arc<AtomicBool>) -> Sink<AlertEvent> {
    let signal = signal.clone();
    Arc::new(move |_event| {
        if !signal.swap(true, Ordering::AcqRel) {
            let _ = slint::invoke_from_event_loop(|| {
                if let Some(app) = crate::app() {
                    app.monitoring_alerts_changed();
                }
            });
        }
        true
    })
}

fn read(backend: &senvakara_app::App) -> Result<HashMap<String, Counts>, CoreError> {
    Ok(counts(
        &backend.monitoring_inbox(None)?,
        &backend.monitoring_unread()?,
    ))
}

/// The sum the sidebar shows: alerts nobody has looked at, over every app.
pub(super) fn unread_total(counts: &HashMap<String, Counts>) -> u32 {
    counts.values().map(|count| count.unread).sum()
}

impl App {
    /// Hear every alert transition from now on and read the counts once.
    pub(in crate::monitoring) fn monitoring_alerts_listen(self: &Rc<Self>) {
        self.backend
            .monitoring_set_alert_sink(sink(&self.mon.alerts.signal));
        self.monitoring_badges_refresh();
    }

    /// Something fired, resolved or went silent: count again, and read the tab again when it
    /// is on screen.
    fn monitoring_alerts_changed(self: &Rc<Self>) {
        self.mon.alerts.signal.store(false, Ordering::Release);
        self.monitoring_badges_refresh();
        self.monitoring_alerts_load();
    }

    /// Read the counts again, off the UI thread.
    pub(in crate::monitoring) fn monitoring_badges_refresh(self: &Rc<Self>) {
        let alerts = &self.mon.alerts;
        let request = alerts.counts_request.get() + 1;
        alerts.counts_request.set(request);
        let backend = self.backend.clone();
        self.run(async move { read(&backend) }, move |app, result| {
            let alerts = &app.mon.alerts;
            // A count that could not be read leaves the last one: no badge is made up.
            let Ok(counts) = result else { return };
            if request != alerts.counts_request.get() || *alerts.counts.borrow() == counts {
                return;
            }
            let total = unread_total(&counts);
            app.tray_alerts_changed(counts.values().map(|count| count.open).sum());
            *alerts.counts.borrow_mut() = counts;
            if let Some(ui) = app.ui.upgrade() {
                ui.global::<Monitoring>().set_unread_total(total as i32);
            }
            if app.mon.shown.get() {
                app.monitoring_publish();
            }
        });
    }

    /// The alerts of one app behind its badges.
    pub(in crate::monitoring) fn monitoring_alert_counts(&self, app_id: &str) -> Counts {
        self.mon
            .alerts
            .counts
            .borrow()
            .get(app_id)
            .copied()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sidebar_sums_what_nobody_has_looked_at() {
        let counts: HashMap<String, Counts> = [
            ("a1".to_string(), Counts { open: 2, unread: 1 }),
            ("a2".to_string(), Counts { open: 0, unread: 3 }),
        ]
        .into();
        assert_eq!(unread_total(&counts), 4);
        assert_eq!(unread_total(&HashMap::new()), 0);
    }
}
