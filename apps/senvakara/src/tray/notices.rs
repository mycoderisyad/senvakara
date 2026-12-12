//! Desktop notifications for alerts (MON-IMPL-33): what the backend words is shown once, a
//! click on it is remembered by an id, and one summary of what is open is shown after the
//! start.
//!
//! The backend decides when an alert notifies (once, again after the repeat interval, one
//! summary for a burst) and what it says, generic or not. This side only refuses to show the
//! same text twice in a row and keeps what a click opens.
//!
//! Threads: the backend calls the sink on its own threads and Windows reports a click on one
//! of its own; both only queue work for the UI thread.

use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use senvakara_app::monitoring::{JumpTarget, Notification};
use senvakara_app::Sink;

use crate::platform::{Toast, Toasts};
use crate::App;

/// The same notification within this time is the same event told twice (the start summary and
/// the first burst, two sources of one transition). A repeat of a firing rule is hours away.
const SAME_WITHIN_MS: i64 = 10_000;
/// The notifications whose click is still known; the platform keeps as many toasts alive.
const KEPT: usize = 32;

/// What a click on a notification opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Click {
    pub(super) app_id: Option<String>,
    pub(super) target: Option<JumpTarget>,
}

struct Shown {
    id: u64,
    key: String,
    at_ms: i64,
    click: Click,
}

/// The notifications shown since the app started.
#[derive(Default)]
pub(super) struct Ledger {
    last_id: u64,
    recent: VecDeque<Shown>,
}

impl Ledger {
    /// The toast to show for `notification`, or `None` when the same one was just shown.
    pub(super) fn admit(&mut self, notification: Notification, now_ms: i64) -> Option<Toast> {
        let app = notification.app_id.as_deref().unwrap_or("");
        let key = format!("{app}|{}|{}", notification.title, notification.body);
        let again = self
            .recent
            .iter()
            .any(|shown| shown.key == key && (now_ms - shown.at_ms).abs() < SAME_WITHIN_MS);
        if again {
            return None;
        }
        self.last_id += 1;
        // Started, still firing and resolved of one alert share a title: the newest replaces
        // the others in the notification centre.
        let tag = format!("{app}|{}", notification.title);
        self.recent.push_back(Shown {
            id: self.last_id,
            key,
            at_ms: now_ms,
            click: Click {
                app_id: notification.app_id,
                target: notification.target,
            },
        });
        if self.recent.len() > KEPT {
            self.recent.pop_front();
        }
        Some(Toast {
            id: self.last_id,
            title: notification.title,
            body: notification.body,
            tag,
        })
    }

    /// What the notification with this id opens; `None` for an id that is not known (any
    /// more).
    pub(super) fn click(&self, id: u64) -> Option<Click> {
        self.recent
            .iter()
            .find(|shown| shown.id == id)
            .map(|shown| shown.click.clone())
    }
}

/// The sink of the backend's notifier: every notification crosses to the UI thread.
fn sink() -> Sink<Notification> {
    Arc::new(|notification| {
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(app) = crate::app() {
                app.notice_arrived(notification);
            }
        });
        true
    })
}

impl App {
    /// Start showing what the backend's notifier says, and ask once for the summary of what
    /// is open since the app last ran.
    pub(super) fn init_notices(self: &Rc<Self>) {
        let clicked: Arc<dyn Fn(u64) + Send + Sync> = Arc::new(|id| {
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(app) = crate::app() {
                    app.notice_clicked(id);
                }
            });
        });
        let data_dir = self.backend.paths.data_dir.clone();
        *self.tray.toasts.borrow_mut() = Some(Toasts::start(data_dir, clicked));
        self.backend.monitoring_set_notifier(sink());
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_alerts_catch_up() },
            |app, summary| {
                // A summary that could not be read is left out: the inbox still has it all.
                if let Ok(Some(summary)) = summary {
                    app.notice_arrived(summary);
                }
            },
        );
    }

    fn notice_arrived(&self, notification: Notification) {
        let toast = self
            .tray
            .ledger
            .borrow_mut()
            .admit(notification, crate::monitoring::now_ms());
        if let (Some(toast), Some(toasts)) = (toast, self.tray.toasts.borrow().as_ref()) {
            toasts.show(toast);
        }
    }

    /// The user clicked a notification: the window comes to the front at what it is about.
    fn notice_clicked(self: &Rc<Self>, id: u64) {
        let Some(click) = self.tray.ledger.borrow().click(id) else {
            return;
        };
        if self.tray_open() {
            self.monitoring_notice_open(click.app_id, click.target);
        }
    }
}

#[cfg(test)]
mod tests {
    use senvakara_app::monitoring::Severity;

    use super::*;

    fn deploy() -> JumpTarget {
        JumpTarget::Deploy {
            app_id: "a1".into(),
            component_id: "c1".into(),
            deployment: None,
        }
    }

    fn notification(title: &str, body: &str) -> Notification {
        Notification {
            title: title.into(),
            body: body.into(),
            severity: Severity::Warning,
            app_id: Some("a1".into()),
            target: Some(deploy()),
        }
    }

    #[test]
    fn the_same_notification_twice_in_a_row_is_shown_once() {
        let mut ledger = Ledger::default();
        let first = ledger.admit(notification("Disk: web", "Started in Shop."), 1_000);
        assert_eq!(first.as_ref().map(|toast| toast.id), Some(1));
        assert_eq!(
            ledger.admit(notification("Disk: web", "Started in Shop."), 3_000),
            None
        );
        // Another text, or the same one for another app, is another notification.
        assert!(ledger
            .admit(notification("Disk: web", "Resolved in Shop."), 3_000)
            .is_some());
        let mut other = notification("Disk: web", "Started in Shop.");
        other.app_id = Some("a2".into());
        assert!(ledger.admit(other, 3_000).is_some());
    }

    #[test]
    fn a_repeat_after_the_interval_is_shown_again_under_a_new_id() {
        let mut ledger = Ledger::default();
        let first = ledger
            .admit(notification("Disk: web", "Still firing in Shop."), 0)
            .unwrap();
        let again = ledger
            .admit(
                notification("Disk: web", "Still firing in Shop."),
                3_600_000,
            )
            .unwrap();
        assert_ne!(first.id, again.id);
        assert_eq!(first.tag, again.tag, "it takes the place of the first");
    }

    #[test]
    fn the_start_summary_and_the_first_burst_with_the_same_words_are_one() {
        let summary = || Notification {
            title: "Senvakara".into(),
            body: "3 alerts in Shop, Blog".into(),
            severity: Severity::Critical,
            app_id: None,
            target: None,
        };
        let mut ledger = Ledger::default();
        assert!(ledger.admit(summary(), 500).is_some());
        assert_eq!(ledger.admit(summary(), 900), None);
    }

    #[test]
    fn a_click_finds_what_its_notification_was_about() {
        let mut ledger = Ledger::default();
        let toast = ledger
            .admit(notification("Deploy failed: web", "Started in Shop."), 0)
            .unwrap();
        assert_eq!(
            ledger.click(toast.id),
            Some(Click {
                app_id: Some("a1".into()),
                target: Some(deploy()),
            })
        );
        assert_eq!(ledger.click(99), None, "an id nobody showed opens nothing");
    }

    #[test]
    fn only_the_newest_notifications_are_remembered() {
        let mut ledger = Ledger::default();
        for round in 0..(KEPT as i64 + 5) {
            ledger.admit(notification(&format!("Rule {round}"), "Started."), round);
        }
        assert_eq!(ledger.click(5), None);
        assert!(ledger.click(6).is_some());
        assert!(ledger.click(KEPT as u64 + 5).is_some());
    }
}
