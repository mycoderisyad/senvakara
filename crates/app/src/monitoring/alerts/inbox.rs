//! The alert inbox of the Alerts tab: entries grouped by app and rule,
//! open ones first, with acknowledge, a timed mute, the jump to the cause
//! and the unread count per app. Acknowledging or muting an entry also
//! tells the state machine of each subject in it, so reminders stop.

use std::sync::Arc;

use senvakara_monitor_core::rules::{InboxEntry, RuleState, Severity, SubjectId, Value};
use senvakara_storage::{Db, InboxRow};
use serde::Serialize;

use super::engine::{poll_providers, AlertEvent, StoredEvent};
use super::notify::{summary, JumpTarget, Notification};
use crate::monitoring::agent::{self, Forward};
use crate::sink::Sink;
use crate::state::{db_err, CmdResult};
use crate::App;

/// One line of the inbox.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InboxView {
    pub id: String,
    pub app_id: String,
    pub rule_id: String,
    pub rule_name: String,
    pub severity: Severity,
    pub open: bool,
    pub first_ms: i64,
    pub last_ms: i64,
    /// How many times a subject started firing, and went silent.
    pub fired: u32,
    pub no_data: u32,
    /// Subjects firing now, and every subject that took part.
    pub firing: Vec<String>,
    pub subjects: Vec<String>,
    pub acknowledged: bool,
    pub muted_until_ms: Option<i64>,
    pub seen: bool,
    pub target: Option<JumpTarget>,
}

/// One event of an entry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InboxEventView {
    pub at_ms: i64,
    pub subject: String,
    pub kind: senvakara_monitor_core::rules::TransitionKind,
    pub value: Option<Value>,
    pub notified: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnreadCount {
    pub app_id: String,
    pub unread: u32,
}

fn entry_of(row: &InboxRow) -> Option<InboxEntry> {
    serde_json::from_str(&row.entry_json).ok()
}

fn view(row: InboxRow) -> InboxView {
    let entry = entry_of(&row);
    let severity = entry
        .as_ref()
        .map(|e| e.severity)
        .unwrap_or(Severity::Warning);
    let names = |set: Option<&std::collections::BTreeSet<SubjectId>>| -> Vec<String> {
        set.map(|s| s.iter().map(|id| id.to_string()).collect())
            .unwrap_or_default()
    };
    InboxView {
        fired: entry.as_ref().map_or(0, |e| e.fired),
        no_data: entry.as_ref().map_or(0, |e| e.no_data),
        firing: names(entry.as_ref().map(|e| &e.firing)),
        subjects: names(entry.as_ref().map(|e| &e.subjects)),
        target: serde_json::from_str(&row.target_json).ok(),
        id: row.id,
        app_id: row.app_id,
        rule_id: row.rule_id,
        rule_name: row.rule_name,
        severity,
        open: row.open,
        first_ms: row.first_ms,
        last_ms: row.last_ms,
        acknowledged: row.acknowledged,
        muted_until_ms: row.muted_until_ms,
        seen: row.seen,
    }
}

/// Applies `change` to the state of each subject firing in entry `id`.
fn each_firing(db: &Db, id: &str, change: impl Fn(&mut RuleState)) -> CmdResult<InboxRow> {
    let row = db.get_inbox(id).map_err(|e| db_err("monitoring", e))?;
    let Some(entry) = entry_of(&row) else {
        return Ok(row);
    };
    let states = db.rule_states().map_err(|e| db_err("monitoring", e))?;
    for subject in &entry.firing {
        let stored = states
            .iter()
            .find(|s| s.rule_id == row.rule_id && s.subject == subject.as_str());
        let Some(Ok(mut state)) = stored.map(|s| serde_json::from_str::<RuleState>(&s.state_json))
        else {
            continue;
        };
        change(&mut state);
        if let Ok(text) = serde_json::to_string(&state) {
            db.save_rule_state(&row.rule_id, subject.as_str(), &text)
                .map_err(|e| db_err("monitoring", e))?;
        }
    }
    Ok(row)
}

pub(crate) fn acknowledge(db: &Db, id: &str) -> CmdResult<()> {
    each_firing(db, id, |state| {
        state.acknowledge();
    })?;
    db.acknowledge_inbox(id)
        .map_err(|e| db_err("monitoring", e))
}

pub(crate) fn mute(db: &Db, id: &str, until_ms: Option<i64>) -> CmdResult<()> {
    each_firing(db, id, |state| match until_ms {
        Some(until) => state.mute_until(until),
        None => state.unmute(),
    })?;
    db.mute_inbox(id, until_ms)
        .map_err(|e| db_err("monitoring", e))
}

impl App {
    /// The inbox of `app_id`, or of every app: open entries first, then
    /// the newest.
    pub fn monitoring_inbox(&self, app_id: Option<String>) -> CmdResult<Vec<InboxView>> {
        let db = self.state.db.lock().unwrap();
        Ok(db
            .list_inbox(app_id.as_deref())
            .map_err(|e| db_err("monitoring", e))?
            .into_iter()
            .map(view)
            .collect())
    }

    /// The events of one entry, oldest first.
    pub fn monitoring_inbox_events(&self, entry_id: String) -> CmdResult<Vec<InboxEventView>> {
        let db = self.state.db.lock().unwrap();
        Ok(db
            .inbox_events(&entry_id)
            .map_err(|e| db_err("monitoring", e))?
            .into_iter()
            .filter_map(|(at_ms, text)| {
                let event: StoredEvent = serde_json::from_str(&text).ok()?;
                Some(InboxEventView {
                    at_ms,
                    subject: event.transition.subject.to_string(),
                    kind: event.transition.kind,
                    value: event.transition.value,
                    notified: event.transition.notify,
                    detail: event.detail,
                })
            })
            .collect())
    }

    /// Acknowledges an entry: no more reminders until it resolves. A rule
    /// a host's agent evaluates is acknowledged there too (in the
    /// background).
    pub fn monitoring_acknowledge(self: &Arc<Self>, entry_id: String) -> CmdResult<()> {
        let rule = {
            let db = self.state.db.lock().unwrap();
            acknowledge(&db, &entry_id)?;
            db.get_inbox(&entry_id).map(|r| r.rule_id).ok()
        };
        if let Some(rule) = rule {
            agent::forward(self, &rule, Forward::Ack);
        }
        Ok(())
    }

    /// Mutes an entry and its firing subjects until `until_ms`, or unmutes;
    /// on a host's agent, every subject of the rule there.
    pub fn monitoring_mute_entry(
        self: &Arc<Self>,
        entry_id: String,
        until_ms: Option<i64>,
    ) -> CmdResult<()> {
        let rule = {
            let db = self.state.db.lock().unwrap();
            mute(&db, &entry_id, until_ms)?;
            db.get_inbox(&entry_id).map(|r| r.rule_id).ok()
        };
        if let Some(rule) = rule {
            agent::forward(self, &rule, Forward::Mute { until_ms });
        }
        Ok(())
    }

    /// Marks the entries of `app_id` as seen.
    pub fn monitoring_mark_seen(&self, app_id: String) -> CmdResult<()> {
        let db = self.state.db.lock().unwrap();
        db.mark_inbox_seen(&app_id)
            .map_err(|e| db_err("monitoring", e))
    }

    /// Unseen, unacknowledged entries per app.
    pub fn monitoring_unread(&self) -> CmdResult<Vec<UnreadCount>> {
        let db = self.state.db.lock().unwrap();
        Ok(db
            .inbox_unread()
            .map_err(|e| db_err("monitoring", e))?
            .into_iter()
            .map(|(app_id, unread)| UnreadCount { app_id, unread })
            .collect())
    }

    /// The notifier hook: worded notifications go to `sink` (the desktop's
    /// tray). A sink that returns false is dropped.
    pub fn monitoring_set_notifier(&self, sink: Sink<Notification>) {
        *self.monitor.service.alerts.notifier.lock().unwrap() = Some(sink);
    }

    /// Every transition goes to `sink`, for the Alerts tab and the badges.
    pub fn monitoring_set_alert_sink(&self, sink: Sink<AlertEvent>) {
        *self.monitor.service.alerts.events.lock().unwrap() = Some(sink);
    }

    /// One summary of the alerts still open, for the desktop to show once
    /// after it starts; `None` when nothing is open.
    pub fn monitoring_alerts_catch_up(&self) -> CmdResult<Option<Notification>> {
        let db = self.state.db.lock().unwrap();
        let open: Vec<InboxRow> = db
            .list_inbox(None)
            .map_err(|e| db_err("monitoring", e))?
            .into_iter()
            .filter(|row| row.open)
            .collect();
        if open.is_empty() {
            return Ok(None);
        }
        let apps: Vec<String> = open
            .iter()
            .map(|row| {
                db.get_app(&row.app_id)
                    .map(|a| a.name)
                    .unwrap_or_else(|_| row.app_id.clone())
            })
            .collect();
        let loudest = open
            .iter()
            .filter_map(entry_of)
            .map(|e| e.severity)
            .max()
            .unwrap_or(Severity::Warning);
        Ok(Some(summary(open.len(), &apps, loudest)))
    }

    /// Polls the provider signals the rules need now (the Alerts tab's
    /// refresh) and starts a sync of the hub, if any (at most once a
    /// minute); host signals come with every live read.
    pub async fn monitoring_poll_alerts(self: &Arc<Self>) -> CmdResult<()> {
        crate::monitoring::hub::sync_soon(self);
        let app = self.clone();
        self.blocking(move || {
            poll_providers(&app, None);
            Ok(())
        })
        .await
    }
}
