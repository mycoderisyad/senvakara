//! Alerts of the Monitoring section (MON-IMPL-29..30, ADR-048): the rules
//! of each app, given by default when a component is added, edited, muted,
//! removed and reset in the Alerts tab; the engine that evaluates them; the
//! inbox; and the notifier hook.
//!
//! - Storage: `senvakara_storage` (schema v13) keeps each rule as the JSON
//!   of `senvakara_monitor_core::rules::Rule`, with a seed row per default
//!   given to a subject, so defaults come exactly once and a removed one
//!   stays removed.
//! - A component gets the defaults of its kind; a component on a host also
//!   gives its app the host rules of that host (disk, memory, sign-ins,
//!   ports, accounts), once per app and host.
//! - Components added before v13 get theirs from `rules::seed_all`, run
//!   when the rules are first read or the engine first runs.
//! - The engine evaluates the rules on every live host read and every
//!   provider poll, keeps each state (v13) and folds transitions into the
//!   inbox (v14); the notifier hook words what the desktop shows.

mod engine;
mod inbox;
mod notify;
mod observe;
mod rules;
mod settings;

#[cfg(test)]
pub(crate) mod tests;

pub use engine::AlertEvent;
pub use inbox::{InboxEventView, InboxView, UnreadCount};
pub use notify::{notifications, AlertNotice, JumpTarget, NoticeKind, Notification};
pub use rules::{RemovedDefault, RuleEdit, RuleView};
pub use settings::AlertSettings;

#[cfg(test)]
pub(crate) use engine::evaluate_round;
pub(crate) use engine::{
    fold_agent, fold_rounds, observer, poll_providers, tell_agent, Heard, State,
};
pub(crate) use observe::{Round, COMPONENT_SIGNALS, HOST_SIGNALS};
pub(crate) use rules::{parse as parse_rule, seed_quietly};
