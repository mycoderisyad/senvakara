//! Issue states and what one more event does to an issue.
//!
//! Unresolved, resolved, ignored (MONITORING.md §7, "Issue life"). An event
//! for a new hash opens an issue and reports [`Notice::NewIssue`]; an event
//! for a resolved issue reopens it and reports [`Notice::Regression`]; an
//! ignored issue counts the event and stays quiet. The store keeps
//! [`Issue`] values; this module decides, it does not persist.

use serde::{Deserialize, Serialize};

use super::Grouping;
use crate::envelope::{Event, Level};

/// Releases and environments remembered per issue.
pub const MAX_RELEASES: usize = 50;

/// Where an issue stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IssueState {
    /// Open: new, or happening again.
    Unresolved,
    /// Marked fixed by the user; a new event reopens it.
    Resolved,
    /// Muted by the user; events are counted without a notice.
    Ignored,
}

/// What a new event means for alerts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    /// First event of a new issue: alert "new issue".
    NewIssue,
    /// A resolved issue happened again: alert "regression".
    Regression,
    /// Nothing to tell.
    Quiet,
}

impl Notice {
    /// Whether the notice should raise an alert.
    pub fn alerts(self) -> bool {
        !matches!(self, Self::Quiet)
    }
}

/// What the user does to an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Mark it fixed.
    Resolve,
    /// Mute it.
    Ignore,
    /// Open it again by hand.
    Reopen,
}

/// The state after one more event, from the state before (`None` for a hash
/// no issue has yet), and what to tell the user.
pub fn on_event(before: Option<IssueState>) -> (IssueState, Notice) {
    match before {
        None => (IssueState::Unresolved, Notice::NewIssue),
        Some(IssueState::Resolved) => (IssueState::Unresolved, Notice::Regression),
        Some(state) => (state, Notice::Quiet),
    }
}

/// The state after a user action.
pub fn on_action(action: Action) -> IssueState {
    match action {
        Action::Resolve => IssueState::Resolved,
        Action::Ignore => IssueState::Ignored,
        Action::Reopen => IssueState::Unresolved,
    }
}

/// One issue: the events that share a grouping hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    /// The grouping hash, 32 lowercase hex digits.
    pub hash: String,
    /// Title of the first event.
    pub title: String,
    /// Culprit of the first event.
    pub culprit: String,
    /// Current state.
    pub state: IssueState,
    /// Events counted, including ignored ones.
    pub count: u64,
    /// When the first event was received, Unix ms.
    pub first_seen_ms: i64,
    /// When the latest event was received, Unix ms.
    pub last_seen_ms: i64,
    /// The most severe level seen.
    pub level: Level,
    /// Releases seen, first [`MAX_RELEASES`].
    pub releases: Vec<String>,
    /// Environments seen, first [`MAX_RELEASES`].
    pub environments: Vec<String>,
}

impl Issue {
    /// Opens an issue for the first event of `grouping`, received at
    /// `received_ms`. The notice is always [`Notice::NewIssue`].
    pub fn open(grouping: &Grouping, event: &Event, received_ms: i64) -> (Self, Notice) {
        let (state, notice) = on_event(None);
        let mut issue = Self {
            hash: grouping.hash.clone(),
            title: grouping.title.clone(),
            culprit: grouping.culprit.clone(),
            state,
            count: 1,
            first_seen_ms: received_ms,
            last_seen_ms: received_ms,
            level: event.level,
            releases: Vec::new(),
            environments: Vec::new(),
        };
        issue.remember(event);
        (issue, notice)
    }

    /// Counts one more event received at `received_ms` and reports what it
    /// means: a resolved issue reopens as a regression.
    pub fn record(&mut self, event: &Event, received_ms: i64) -> Notice {
        let (state, notice) = on_event(Some(self.state));
        self.state = state;
        self.count = self.count.saturating_add(1);
        self.first_seen_ms = self.first_seen_ms.min(received_ms);
        self.last_seen_ms = self.last_seen_ms.max(received_ms);
        if severity(event.level) > severity(self.level) {
            self.level = event.level;
        }
        self.remember(event);
        notice
    }

    /// Applies a user action.
    pub fn apply(&mut self, action: Action) {
        self.state = on_action(action);
    }

    fn remember(&mut self, event: &Event) {
        for (seen, value) in [
            (&mut self.releases, &event.release),
            (&mut self.environments, &event.environment),
        ] {
            if let Some(value) = value {
                if seen.len() < MAX_RELEASES && !seen.contains(value) {
                    seen.push(value.clone());
                }
            }
        }
    }
}

fn severity(level: Level) -> u8 {
    match level {
        Level::Debug => 0,
        Level::Info => 1,
        Level::Warning => 2,
        Level::Error => 3,
        Level::Fatal => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_move_as_the_issue_life_says() {
        assert_eq!(on_event(None), (IssueState::Unresolved, Notice::NewIssue));
        assert_eq!(
            on_event(Some(IssueState::Unresolved)),
            (IssueState::Unresolved, Notice::Quiet)
        );
        assert_eq!(
            on_event(Some(IssueState::Resolved)),
            (IssueState::Unresolved, Notice::Regression)
        );
        assert_eq!(
            on_event(Some(IssueState::Ignored)),
            (IssueState::Ignored, Notice::Quiet)
        );
        assert!(Notice::Regression.alerts() && Notice::NewIssue.alerts());
        assert!(!Notice::Quiet.alerts());
    }
}
