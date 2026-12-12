//! Grouping of transitions for the alert inbox (MONITORING.md §6): one
//! entry per app and rule, so a flapping subject makes one entry with a
//! count instead of a list.

use super::state::{Transition, TransitionKind};
use super::{secs_to_ms, AppId, RuleId, Severity, SubjectId, UnixMs};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// How long a closed entry still takes in a new firing of its rule, in
/// seconds. Starting value: an hour covers a flapping check or a service
/// that crash-loops for a while, and a firing the next day is news again.
pub const INBOX_QUIET_SECS: u64 = 60 * 60;

/// One line of the inbox: the alerts of one rule in one app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxEntry {
    pub app: AppId,
    pub rule: RuleId,
    /// The loudest severity seen in this entry.
    pub severity: Severity,
    pub first_ms: UnixMs,
    pub last_ms: UnixMs,
    /// How many times a subject started firing.
    pub fired: u32,
    /// How many times a subject went silent.
    pub no_data: u32,
    /// Subjects firing now (held through No data included).
    pub firing: BTreeSet<SubjectId>,
    /// Every subject that took part.
    pub subjects: BTreeSet<SubjectId>,
}

impl InboxEntry {
    /// Whether any subject of the entry is still firing.
    pub fn is_open(&self) -> bool {
        !self.firing.is_empty()
    }

    fn takes(&self, app: &AppId, event: &Transition) -> bool {
        self.app == *app
            && self.rule == event.rule
            && (self.is_open()
                || event.at_ms.saturating_sub(self.last_ms) < secs_to_ms(INBOX_QUIET_SECS))
    }
}

/// Folds one transition of a rule of `app` into `entries`. An event joins
/// the newest entry of the same app and rule while that entry is open or
/// closed for less than [`INBOX_QUIET_SECS`]; otherwise a firing or a
/// no-data start opens a new entry. A resolve, a reminder or a no-data end
/// with no entry to join is dropped: there is nothing to show for it.
/// Events are expected in time order; an earlier one does not move
/// `last_ms` back.
pub fn fold_inbox(entries: &mut Vec<InboxEntry>, app: &AppId, event: &Transition) {
    let index = entries.iter().rposition(|entry| entry.takes(app, event));
    let entry = match index {
        Some(index) => &mut entries[index],
        None => {
            if !matches!(
                event.kind,
                TransitionKind::StartedFiring | TransitionKind::NoDataStarted
            ) {
                return;
            }
            entries.push(InboxEntry {
                app: app.clone(),
                rule: event.rule.clone(),
                severity: event.severity,
                first_ms: event.at_ms,
                last_ms: event.at_ms,
                fired: 0,
                no_data: 0,
                firing: BTreeSet::new(),
                subjects: BTreeSet::new(),
            });
            let last = entries.len() - 1;
            &mut entries[last]
        }
    };
    entry.severity = entry.severity.max(event.severity);
    entry.first_ms = entry.first_ms.min(event.at_ms);
    entry.last_ms = entry.last_ms.max(event.at_ms);
    entry.subjects.insert(event.subject.clone());
    match event.kind {
        // A start of a subject already firing (the desktop and an agent
        // both saw it) is the same alert, not another one.
        TransitionKind::StartedFiring => {
            if entry.firing.insert(event.subject.clone()) {
                entry.fired = entry.fired.saturating_add(1);
            }
        }
        TransitionKind::Resolved => {
            entry.firing.remove(&event.subject);
        }
        TransitionKind::NoDataStarted => entry.no_data = entry.no_data.saturating_add(1),
        TransitionKind::RepeatDue | TransitionKind::NoDataEnded => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: UnixMs = 60_000;

    fn event(subject: &str, kind: TransitionKind, at_ms: UnixMs) -> Transition {
        Transition {
            rule: RuleId::new("service_down"),
            subject: SubjectId::new(subject),
            kind,
            at_ms,
            severity: Severity::Critical,
            value: None,
            notify: true,
        }
    }

    #[test]
    fn a_flapping_subject_makes_one_entry_with_a_count() {
        let app = AppId::new("shop").unwrap();
        let mut entries = Vec::new();
        for round in 0..5 {
            let at = round * 10 * MINUTE;
            fold_inbox(
                &mut entries,
                &app,
                &event("web", TransitionKind::StartedFiring, at),
            );
            fold_inbox(
                &mut entries,
                &app,
                &event("web", TransitionKind::Resolved, at + MINUTE),
            );
        }
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.fired, 5);
        assert_eq!(entry.first_ms, 0);
        assert_eq!(entry.last_ms, 41 * MINUTE);
        assert!(!entry.is_open());
    }

    #[test]
    fn subjects_of_one_rule_in_one_app_share_an_entry_but_apps_do_not() {
        let shop = AppId::new("shop").unwrap();
        let blog = AppId::new("blog").unwrap();
        let mut entries = Vec::new();
        fold_inbox(
            &mut entries,
            &shop,
            &event("web", TransitionKind::StartedFiring, 0),
        );
        fold_inbox(
            &mut entries,
            &shop,
            &event("db", TransitionKind::StartedFiring, MINUTE),
        );
        fold_inbox(
            &mut entries,
            &blog,
            &event("web", TransitionKind::StartedFiring, MINUTE),
        );
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].firing.len(), 2);
        fold_inbox(
            &mut entries,
            &shop,
            &event("web", TransitionKind::Resolved, 2 * MINUTE),
        );
        assert!(entries[0].is_open());
    }

    #[test]
    fn a_firing_long_after_the_last_one_opens_a_new_entry() {
        let app = AppId::new("shop").unwrap();
        let mut entries = Vec::new();
        fold_inbox(
            &mut entries,
            &app,
            &event("web", TransitionKind::StartedFiring, 0),
        );
        fold_inbox(
            &mut entries,
            &app,
            &event("web", TransitionKind::Resolved, MINUTE),
        );
        let later = MINUTE + secs_to_ms(INBOX_QUIET_SECS);
        fold_inbox(
            &mut entries,
            &app,
            &event("web", TransitionKind::StartedFiring, later),
        );
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn a_resolve_with_no_entry_is_dropped() {
        let app = AppId::new("shop").unwrap();
        let mut entries = Vec::new();
        fold_inbox(
            &mut entries,
            &app,
            &event("web", TransitionKind::Resolved, 0),
        );
        fold_inbox(
            &mut entries,
            &app,
            &event("web", TransitionKind::RepeatDue, 0),
        );
        assert!(entries.is_empty());
    }

    #[test]
    fn a_second_start_of_a_subject_already_firing_is_not_counted() {
        let app = AppId::new("shop").unwrap();
        let mut entries = Vec::new();
        for at in [0, MINUTE] {
            fold_inbox(
                &mut entries,
                &app,
                &event("web", TransitionKind::StartedFiring, at),
            );
        }
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].fired, 1);
        assert_eq!(entries[0].last_ms, MINUTE);
    }

    #[test]
    fn the_counts_stop_at_their_largest_value() {
        let app = AppId::new("shop").unwrap();
        let mut entries = Vec::new();
        fold_inbox(
            &mut entries,
            &app,
            &event("web", TransitionKind::StartedFiring, 0),
        );
        entries[0].fired = u32::MAX;
        entries[0].no_data = u32::MAX;
        fold_inbox(
            &mut entries,
            &app,
            &event("db", TransitionKind::StartedFiring, MINUTE),
        );
        fold_inbox(
            &mut entries,
            &app,
            &event("db", TransitionKind::NoDataStarted, MINUTE),
        );
        assert_eq!((entries[0].fired, entries[0].no_data), (u32::MAX, u32::MAX));
    }
}
