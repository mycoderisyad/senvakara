//! What the inbox draws: one row per entry, the events of its history, and the counts behind
//! the badges. Pure, so they are tested without a window. Names of rules and subjects are
//! plain text, cut.

use std::collections::HashMap;

use senvakara_app::monitoring::{
    InboxEventView, InboxView, Severity, TransitionKind, UnreadCount, Value,
};

use crate::{MonAlert, MonAlertEvent};

use super::super::chart::{moment_text, OffsetFn};
use super::super::wording::{count, plain, sentence, NAME_CAP};
use super::jump::jump_label;

/// The most subjects an entry names before it counts the rest.
const SUBJECTS_SHOWN: usize = 3;
/// The longest state word or fingerprint of an event's value.
const VALUE_CAP: usize = 60;

pub(super) fn severity_word(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "Critical",
        Severity::Warning => "Warning",
        Severity::Info => "Info",
    }
}

/// Whether a timed mute is in force at `now_ms`.
pub(super) fn muted_at(muted_until_ms: Option<i64>, now_ms: i64) -> bool {
    muted_until_ms.is_some_and(|until| now_ms < until)
}

/// The shape and the word of an entry: resolved, muted, acknowledged or open.
pub(super) fn entry_state(
    entry: &InboxView,
    now_ms: i64,
    offset: OffsetFn,
) -> (&'static str, String) {
    if !entry.open {
        return ("live", "Resolved".to_string());
    }
    match entry.muted_until_ms {
        Some(until) if now_ms < until => (
            "idle",
            format!("Muted until {}", moment_text(until, offset)),
        ),
        _ if entry.acknowledged => ("idle", "Acknowledged".to_string()),
        _ => ("attention", "Open".to_string()),
    }
}

/// "web, worker and 2 more".
fn named(subjects: &[String], name_of: &dyn Fn(&str) -> String) -> String {
    let mut names: Vec<String> = subjects
        .iter()
        .take(SUBJECTS_SHOWN)
        .map(|subject| plain(&name_of(subject), NAME_CAP))
        .collect();
    let rest = subjects.len().saturating_sub(SUBJECTS_SHOWN);
    if rest > 0 {
        let last = names.pop().unwrap_or_default();
        names.push(format!("{last} and {rest} more"));
    }
    names.join(", ")
}

/// What the entry is about: where it fires now, or where it did, and how often.
pub(super) fn entry_detail(entry: &InboxView, name_of: &dyn Fn(&str) -> String) -> String {
    let mut parts = Vec::new();
    if !entry.firing.is_empty() {
        parts.push(format!("Firing on {}", named(&entry.firing, name_of)));
    } else if !entry.subjects.is_empty() {
        parts.push(format!("Was on {}", named(&entry.subjects, name_of)));
    }
    if entry.fired > 0 {
        parts.push(format!(
            "fired {}",
            count(entry.fired as usize, "time", "times")
        ));
    }
    if entry.no_data > 0 {
        parts.push(format!(
            "went silent {}",
            count(entry.no_data as usize, "time", "times")
        ));
    }
    parts.join("  ·  ")
}

/// One row of the inbox.
pub(super) fn alert_row(
    entry: &InboxView,
    name_of: &dyn Fn(&str) -> String,
    now_ms: i64,
    offset: OffsetFn,
) -> MonAlert {
    let (tone, state) = entry_state(entry, now_ms, offset);
    MonAlert {
        id: entry.id.as_str().into(),
        tone: tone.into(),
        state: state.into(),
        severity: severity_word(entry.severity).into(),
        title: plain(&entry.rule_name, NAME_CAP).into(),
        times: format!(
            "First {}  ·  last {}",
            moment_text(entry.first_ms, offset),
            moment_text(entry.last_ms, offset)
        )
        .into(),
        detail: entry_detail(entry, name_of).into(),
        open: entry.open,
        acknowledged: entry.acknowledged,
        muted: entry.open && muted_at(entry.muted_until_ms, now_ms),
        unseen: !entry.seen,
        jump: entry
            .target
            .as_ref()
            .map(|target| jump_label(target, offset))
            .unwrap_or_default()
            .into(),
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::Number(number) => format!("{number}"),
        Value::Text(word) => plain(word, VALUE_CAP),
    }
}

/// One event of an entry's history: what happened to which subject, at which value.
pub(super) fn event_row(
    event: &InboxEventView,
    name_of: &dyn Fn(&str) -> String,
    offset: OffsetFn,
) -> MonAlertEvent {
    let what = match event.kind {
        TransitionKind::StartedFiring => "started firing",
        TransitionKind::Resolved => "resolved",
        TransitionKind::RepeatDue => "is still firing",
        TransitionKind::NoDataStarted => "stopped reporting",
        TransitionKind::NoDataEnded => "reports again",
    };
    let mut text = format!("{} {what}", plain(&name_of(&event.subject), NAME_CAP));
    if let Some(value) = &event.value {
        text.push_str(&format!(" at {}", value_text(value)));
    }
    text.push('.');
    if let Some(detail) = event.detail.as_deref().map(sentence) {
        if !detail.is_empty() {
            text.push(' ');
            text.push_str(&detail);
        }
    }
    if !event.notified {
        text.push_str(" No notification was sent.");
    }
    MonAlertEvent {
        time: moment_text(event.at_ms, offset).into(),
        text: text.into(),
    }
}

/// The alerts of one app behind its badges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::monitoring) struct Counts {
    /// Entries that are open now.
    pub(in crate::monitoring) open: u32,
    /// Entries nobody has looked at or acknowledged.
    pub(in crate::monitoring) unread: u32,
}

/// The counts per app id, from the inbox of every app and the unread counts.
pub(super) fn counts(inbox: &[InboxView], unread: &[UnreadCount]) -> HashMap<String, Counts> {
    let mut by_app: HashMap<String, Counts> = HashMap::new();
    for entry in inbox.iter().filter(|entry| entry.open) {
        by_app.entry(entry.app_id.clone()).or_default().open += 1;
    }
    for row in unread {
        by_app.entry(row.app_id.clone()).or_default().unread += row.unread;
    }
    by_app
}

#[cfg(test)]
mod tests;
