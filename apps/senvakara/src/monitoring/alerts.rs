//! The Alerts tab of one app (MON-IMPL-29, MON-IMPL-30) and the badges that count alerts: the
//! inbox, open entries first, with acknowledge, a timed mute, the history of an entry and
//! "Jump to cause"; and the rules with on and off, threshold and hold edits, mute, remove,
//! reset and the restore of a removed default.
//!
//! The inbox and the rules are read when the tab opens, after every action and when the
//! backend reports a transition; never on a timer. Opening the tab marks the app's entries as
//! seen. Provider rules are checked on "Check now" only.
//!
//! The tab also holds the settings of alerts for every app (`settings`: the tray, the text of
//! notifications, background reading) and is where a clicked desktop notification lands
//! (`landing`).
//!
//! Threads: the backend calls the alert sink on its own threads; the sink only sets a flag
//! and queues one refresh on the UI thread (`badges`).

mod actions;
mod badges;
mod entries;
mod jump;
mod landing;
mod rules;
mod settings;
mod subjects;

pub(super) use self::entries::Counts;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use senvakara_app::monitoring::{
    AlertSettings, InboxEventView, InboxView, RemovedDefault, RuleView,
};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::inventory::friendly;
use crate::{App, MonAlert, MonAlertEvent, MonRemovedRule, MonRule, Monitoring};

use super::chart::local_offset_ms;
use super::tabs::Tab;
use super::{now_ms, Page};

use self::entries::{alert_row, event_row};
use self::landing::Landing;
use self::rules::{hold_text, removed_row, rule_row, threshold_text, MUTE_CHOICES};

/// What the tab shows below its switch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum View {
    #[default]
    Inbox,
    Rules,
    /// The tray, the text of notifications and background reading, for every app.
    Settings,
}

impl View {
    fn of(id: &str) -> Self {
        match id {
            "rules" => Self::Rules,
            "settings" => Self::Settings,
            _ => Self::Inbox,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Rules => "rules",
            Self::Settings => "settings",
        }
    }
}

/// What one read of the tab brings.
struct Loaded {
    inbox: Vec<InboxView>,
    rules: Vec<RuleView>,
    removed: Vec<RemovedDefault>,
}

#[derive(Default)]
pub(super) struct Alerts {
    /// The app whose Alerts tab is on screen.
    entered: RefCell<Option<String>>,
    /// Bumped by every read and when the tab is left: an answer to an older read is dropped.
    request: Cell<u64>,
    view: Cell<View>,
    inbox: RefCell<Vec<InboxView>>,
    rules: RefCell<Vec<RuleView>>,
    removed: RefCell<Vec<RemovedDefault>>,
    /// The entry whose actions and history are shown.
    open_entry: RefCell<Option<String>>,
    /// Bumped by every read of an entry's history.
    events_request: Cell<u64>,
    /// The rule whose editor is shown.
    open_rule: RefCell<Option<String>>,
    /// The provider rules are being checked.
    checking: Cell<bool>,
    /// Open and unread alerts per app id, for the badges.
    counts: RefCell<HashMap<String, Counts>>,
    counts_request: Cell<u64>,
    /// Set by the alert sink: a refresh is already queued on the UI thread.
    signal: Arc<AtomicBool>,
    /// The settings as last read; `None` until they were.
    settings: RefCell<Option<AlertSettings>>,
    settings_request: Cell<u64>,
    /// Where a clicked notification leads, until the apps are known.
    landing: RefCell<Option<Landing>>,
}

impl Alerts {
    /// The section closed: a clicked notification that never found its app leads nowhere.
    pub(super) fn forget_landing(&self) {
        self.landing.borrow_mut().take();
    }
}

fn load(backend: &senvakara_app::App, app_id: String) -> Result<Loaded, CoreError> {
    let loaded = Loaded {
        inbox: backend.monitoring_inbox(Some(app_id.clone()))?,
        rules: backend.monitoring_rules(app_id.clone())?,
        removed: backend.monitoring_removed_defaults(app_id.clone())?,
    };
    // The entries were read with their "new" marks; from here on they count as seen. A mark
    // that could not be written only leaves the badge up.
    let _ = backend.monitoring_mark_seen(app_id);
    Ok(loaded)
}

/// The name behind a subject id of a rule or an entry: a component, a host, or the id itself
/// when neither is known any more.
fn subject_name(names: &HashMap<String, String>, id: &str) -> String {
    names
        .get(id)
        .or_else(|| id.strip_prefix("host:").and_then(|host| names.get(host)))
        .cloned()
        .unwrap_or_else(|| id.to_string())
}

impl App {
    pub(super) fn monitoring_alerts_models(&self, view: &Monitoring) {
        let choices: Vec<SharedString> = MUTE_CHOICES
            .iter()
            .map(|(_, word)| (*word).into())
            .collect();
        view.set_mute_choices(ModelRc::new(VecModel::from(choices)));
    }

    /// The app whose Alerts tab is the page in front.
    fn monitoring_alerts_app(&self) -> Option<String> {
        if !self.mon.shown.get() || self.mon.tab.get() != Tab::Alerts {
            return None;
        }
        match &*self.mon.page.borrow() {
            Page::App(id) => Some(id.clone()),
            _ => None,
        }
    }

    /// Open or leave the tab to match what is on screen. Called whenever the page or the tab
    /// changes; cheap when nothing did.
    pub(super) fn monitoring_alerts_sync(self: &Rc<Self>) {
        let Some(app_id) = self.monitoring_alerts_app() else {
            self.monitoring_alerts_leave();
            return;
        };
        if self.mon.alerts.entered.borrow().as_deref() == Some(app_id.as_str()) {
            return;
        }
        self.monitoring_alerts_leave();
        *self.mon.alerts.entered.borrow_mut() = Some(app_id);
        self.monitoring_alerts_publish_view();
        self.monitoring_alerts_load();
    }

    /// The tab left the screen: nothing it read is kept, and an answer still on its way is
    /// dropped. The counts of the badges stay.
    pub(super) fn monitoring_alerts_leave(&self) {
        let alerts = &self.mon.alerts;
        if alerts.entered.borrow_mut().take().is_none() {
            return;
        }
        alerts.request.set(alerts.request.get() + 1);
        alerts.events_request.set(alerts.events_request.get() + 1);
        alerts.inbox.borrow_mut().clear();
        alerts.rules.borrow_mut().clear();
        alerts.removed.borrow_mut().clear();
        alerts.open_entry.borrow_mut().take();
        alerts.open_rule.borrow_mut().take();
        alerts.view.set(View::Inbox);
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_alerts(ModelRc::new(VecModel::<MonAlert>::default()));
            view.set_rules(ModelRc::new(VecModel::<MonRule>::default()));
            view.set_removed_rules(ModelRc::new(VecModel::<MonRemovedRule>::default()));
            view.set_alert_events(ModelRc::new(VecModel::<MonAlertEvent>::default()));
            view.set_alert_events_note("".into());
            view.set_alert_open("".into());
            view.set_alert_subjects(ModelRc::default());
            view.set_rule_open("".into());
            view.set_rule_problem("".into());
            view.set_alert_status("".into());
            view.set_alert_notice("".into());
            view.set_alert_view("inbox".into());
        }
    }

    fn monitoring_alerts_publish_view(&self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>()
                .set_alert_view(self.mon.alerts.view.get().id().into());
        }
    }

    pub(super) fn monitoring_alerts_view_picked(self: &Rc<Self>, id: &str) {
        let view = View::of(id);
        self.mon.alerts.view.set(view);
        self.monitoring_alerts_publish_view();
        self.monitoring_alerts_say("");
        if view == View::Settings {
            self.monitoring_alert_settings_load();
        }
    }

    /// Read the inbox and the rules of the open app again, off the UI thread.
    pub(super) fn monitoring_alerts_load(self: &Rc<Self>) {
        let alerts = &self.mon.alerts;
        let Some(app_id) = alerts.entered.borrow().clone() else {
            return;
        };
        let request = alerts.request.get() + 1;
        alerts.request.set(request);
        let backend = self.backend.clone();
        self.run(async move { load(&backend, app_id) }, move |app, result| {
            app.monitoring_alerts_loaded(request, result)
        });
    }

    fn monitoring_alerts_loaded(self: &Rc<Self>, request: u64, result: Result<Loaded, CoreError>) {
        let alerts = &self.mon.alerts;
        // The tab was left or opened for another app meanwhile.
        if request != alerts.request.get() || alerts.entered.borrow().is_none() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let loaded = match result {
            Ok(loaded) => loaded,
            Err(error) => {
                // What an earlier read showed stays: it is still what was last seen.
                view.set_alert_status(friendly(&error).into());
                return;
            }
        };
        view.set_alert_status("".into());
        *alerts.inbox.borrow_mut() = loaded.inbox;
        *alerts.rules.borrow_mut() = loaded.rules;
        *alerts.removed.borrow_mut() = loaded.removed;
        self.monitoring_alerts_publish();
        // The read marked the entries as seen: the badges follow.
        self.monitoring_badges_refresh();
    }

    /// The names of the components and hosts a rule or an entry can be about, by id.
    fn monitoring_subject_names(&self) -> HashMap<String, String> {
        let mut names: HashMap<String, String> = self
            .mon
            .hosts
            .borrow()
            .iter()
            .map(|host| (host.host_id.clone(), host.name.clone()))
            .collect();
        names.extend(
            self.mon
                .components
                .borrow()
                .iter()
                .map(|component| (component.id.clone(), component.name.clone())),
        );
        names
    }

    /// Draw the inbox, the rules and the removed defaults from what was last read.
    fn monitoring_alerts_publish(self: &Rc<Self>) {
        let alerts = &self.mon.alerts;
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let names = self.monitoring_subject_names();
        let name_of = |id: &str| subject_name(&names, id);
        let now = now_ms();
        let inbox = alerts.inbox.borrow();
        let entries: Vec<MonAlert> = inbox
            .iter()
            .map(|entry| alert_row(entry, &name_of, now, &local_offset_ms))
            .collect();
        view.set_alerts(ModelRc::new(VecModel::from(entries)));
        let rules: Vec<MonRule> = alerts
            .rules
            .borrow()
            .iter()
            .map(|rule| {
                let subject = rule
                    .component_id
                    .as_deref()
                    .or(rule.host_id.as_deref())
                    .map(&name_of)
                    .unwrap_or_default();
                let firing = inbox
                    .iter()
                    .any(|entry| entry.open && entry.rule_id == rule.rule.id.as_str());
                rule_row(rule, &subject, firing, now, &local_offset_ms)
            })
            .collect();
        view.set_rules(ModelRc::new(VecModel::from(rules)));
        let removed: Vec<MonRemovedRule> = alerts
            .removed
            .borrow()
            .iter()
            .map(|removed| removed_row(removed, &name_of(&removed.subject)))
            .collect();
        view.set_removed_rules(ModelRc::new(VecModel::from(removed)));

        // An entry or a rule that is gone closes; an open entry reads its history again.
        let open_entry = alerts
            .open_entry
            .borrow()
            .clone()
            .filter(|id| inbox.iter().any(|entry| entry.id == *id));
        drop(inbox);
        *alerts.open_entry.borrow_mut() = open_entry.clone();
        view.set_alert_open(open_entry.as_deref().unwrap_or("").into());
        self.monitoring_alert_subjects_publish();
        match open_entry {
            Some(id) => self.monitoring_alert_events(id),
            None => view.set_alert_events(ModelRc::new(VecModel::<MonAlertEvent>::default())),
        }
        let open_rule = alerts.open_rule.borrow().clone().filter(|id| {
            alerts
                .rules
                .borrow()
                .iter()
                .any(|rule| rule.rule.id.as_str() == id)
        });
        view.set_rule_open(open_rule.as_deref().unwrap_or("").into());
        *alerts.open_rule.borrow_mut() = open_rule;
    }

    /// Say what the last action could not do; "" takes the sentence away.
    fn monitoring_alerts_say(&self, notice: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>().set_alert_notice(notice.into());
        }
    }

    /// Show or hide the actions and the history of an entry.
    pub(super) fn monitoring_alert_toggle(self: &Rc<Self>, id: &str) {
        let alerts = &self.mon.alerts;
        let opening = alerts.open_entry.borrow().as_deref() != Some(id);
        *alerts.open_entry.borrow_mut() = opening.then(|| id.to_string());
        self.monitoring_alerts_say("");
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        view.set_alert_events(ModelRc::new(VecModel::<MonAlertEvent>::default()));
        view.set_alert_events_note("".into());
        view.set_alert_open(if opening { id.into() } else { "".into() });
        self.monitoring_alert_subjects_publish();
        if opening {
            self.monitoring_alert_events(id.to_string());
        } else {
            alerts.events_request.set(alerts.events_request.get() + 1);
        }
    }

    /// Read the history of the open entry, off the UI thread.
    fn monitoring_alert_events(self: &Rc<Self>, entry_id: String) {
        let alerts = &self.mon.alerts;
        let request = alerts.events_request.get() + 1;
        alerts.events_request.set(request);
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_inbox_events(entry_id) },
            move |app, result| app.monitoring_alert_events_done(request, result),
        );
    }

    fn monitoring_alert_events_done(
        &self,
        request: u64,
        result: Result<Vec<InboxEventView>, CoreError>,
    ) {
        let alerts = &self.mon.alerts;
        if request != alerts.events_request.get() || alerts.open_entry.borrow().is_none() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let events = match result {
            Ok(events) => events,
            Err(error) => {
                view.set_alert_events_note(friendly(&error).into());
                return;
            }
        };
        let names = self.monitoring_subject_names();
        let name_of = |id: &str| subject_name(&names, id);
        // The newest event first: it is the one the entry is open for.
        let rows: Vec<MonAlertEvent> = events
            .iter()
            .rev()
            .map(|event| event_row(event, &name_of, &local_offset_ms))
            .collect();
        view.set_alert_events_note(
            if rows.is_empty() {
                "No event of this entry is kept."
            } else {
                ""
            }
            .into(),
        );
        view.set_alert_events(ModelRc::new(VecModel::from(rows)));
    }

    /// Show or hide the editor of a rule, filled with what the rule holds now.
    pub(super) fn monitoring_rule_toggle(&self, id: &str) {
        let alerts = &self.mon.alerts;
        let opening = alerts.open_rule.borrow().as_deref() != Some(id);
        let fields = alerts
            .rules
            .borrow()
            .iter()
            .find(|rule| rule.rule.id.as_str() == id)
            .map(|rule| (threshold_text(&rule.rule.condition), hold_text(rule)));
        let Some((threshold, hold)) = fields else {
            return;
        };
        *alerts.open_rule.borrow_mut() = opening.then(|| id.to_string());
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_rule_threshold(threshold.into());
            view.set_rule_hold(hold.into());
            view.set_rule_problem("".into());
            view.set_rule_open(if opening { id.into() } else { "".into() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_the_tab_does_not_know_is_the_inbox() {
        for view in [View::Inbox, View::Rules, View::Settings] {
            assert_eq!(View::of(view.id()), view);
        }
        assert_eq!(View::of(""), View::Inbox);
        assert_eq!(View::of("quit"), View::Inbox);
    }

    #[test]
    fn a_subject_is_named_by_its_component_or_host_and_else_by_its_id() {
        let names: HashMap<String, String> = [
            ("c1".to_string(), "web".to_string()),
            ("h1".to_string(), "prod-1".to_string()),
        ]
        .into();
        assert_eq!(subject_name(&names, "c1"), "web");
        assert_eq!(subject_name(&names, "h1"), "prod-1");
        assert_eq!(subject_name(&names, "host:h1"), "prod-1");
        assert_eq!(subject_name(&names, "gone"), "gone");
    }
}
