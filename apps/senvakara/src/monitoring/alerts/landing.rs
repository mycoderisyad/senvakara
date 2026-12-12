//! Where a click on a desktop notification lands (MON-IMPL-33): the cause of the alert it was
//! about, through the same path as "Jump to cause"; the Alerts tab of its app when the cause
//! cannot be opened; All apps for a summary of several apps.
//!
//! The section may not be open when the click comes, and an app is only known after a read, so
//! the place is kept until the next read of the apps has arrived.

use std::rc::Rc;

use senvakara_app::monitoring::JumpTarget;

use crate::App;

/// Where a notification leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Landing {
    /// A summary of several apps, or of none that is named.
    AllApps,
    /// The Alerts tab of this app.
    Alerts(String),
    /// The cause of one alert of this app.
    Cause(String, JumpTarget),
}

fn app_of(target: &JumpTarget) -> &str {
    match target {
        JumpTarget::Chart { app_id, .. }
        | JumpTarget::Log { app_id, .. }
        | JumpTarget::Deploy { app_id, .. }
        | JumpTarget::Security { app_id, .. }
        | JumpTarget::Issue { app_id, .. } => app_id,
    }
}

/// Where a notification about `app_id` and `target` leads. The app the notification names
/// wins over the one inside its target; they are the same unless the backend is wrong.
pub(super) fn landing(app_id: Option<String>, target: Option<JumpTarget>) -> Landing {
    let app_id = app_id
        .or_else(|| target.as_ref().map(|target| app_of(target).to_string()))
        .filter(|id| !id.is_empty());
    match (app_id, target) {
        (Some(app_id), Some(target)) => Landing::Cause(app_id, target),
        (Some(app_id), None) => Landing::Alerts(app_id),
        (None, _) => Landing::AllApps,
    }
}

impl App {
    /// A notification was clicked: show Monitoring at what it was about.
    pub(crate) fn monitoring_notice_open(
        self: &Rc<Self>,
        app_id: Option<String>,
        target: Option<JumpTarget>,
    ) {
        *self.mon.alerts.landing.borrow_mut() = Some(landing(app_id, target));
        self.go_to_section("monitoring");
        self.monitoring_land(false);
        // The app is not known yet (the section just opened, or the app is new): a read of
        // the apps settles it.
        if self.mon.alerts.landing.borrow().is_some() {
            self.monitoring_reload();
        }
    }

    /// Go where the last clicked notification leads, when one is waiting. `settled` after a
    /// read of the apps: an app that is still unknown is gone, and All apps is shown instead.
    pub(in crate::monitoring) fn monitoring_land(self: &Rc<Self>, settled: bool) {
        if !self.mon.shown.get() {
            return;
        }
        let Some(landing) = self.mon.alerts.landing.borrow().clone() else {
            return;
        };
        let app_id = match &landing {
            Landing::AllApps => None,
            Landing::Alerts(app_id) | Landing::Cause(app_id, _) => Some(app_id.clone()),
        };
        let known = app_id.as_ref().is_some_and(|id| {
            self.mon
                .apps
                .borrow()
                .iter()
                .any(|app| app.app.id == id.as_str())
        });
        if app_id.is_some() && !known && !settled {
            return;
        }
        self.mon.alerts.landing.borrow_mut().take();
        match landing {
            Landing::Cause(app_id, target) if known => {
                self.monitoring_open_app(&app_id);
                if let Err(why) = self.monitoring_jump_to(&app_id, &target) {
                    // The alert itself is in the inbox, with the reason its cause is not.
                    self.monitoring_open_alerts(&app_id);
                    self.monitoring_alerts_say(&why);
                }
            }
            Landing::Alerts(app_id) if known => self.monitoring_open_alerts(&app_id),
            _ => self.monitoring_open_all(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deploy(app: &str) -> JumpTarget {
        JumpTarget::Deploy {
            app_id: app.into(),
            component_id: "c1".into(),
            deployment: None,
        }
    }

    #[test]
    fn a_notification_about_one_alert_lands_on_its_cause() {
        assert_eq!(
            landing(Some("a1".into()), Some(deploy("a1"))),
            Landing::Cause("a1".into(), deploy("a1"))
        );
        // The target names its app when the notification does not.
        assert_eq!(
            landing(None, Some(deploy("a2"))),
            Landing::Cause("a2".into(), deploy("a2"))
        );
    }

    #[test]
    fn a_notification_without_a_cause_lands_on_the_alerts_of_its_app() {
        assert_eq!(
            landing(Some("a1".into()), None),
            Landing::Alerts("a1".into())
        );
    }

    #[test]
    fn a_summary_of_several_apps_lands_on_all_apps() {
        assert_eq!(landing(None, None), Landing::AllApps);
        assert_eq!(landing(Some(String::new()), None), Landing::AllApps);
    }
}
