//! Alerts of the Monitoring section (MON-IMPL-29..30, ADR-048): the rules
//! of each app, given by default when a component is added, edited, muted,
//! removed and reset in the Alerts tab.
//!
//! - Storage: `senvakara_storage` (schema v13) keeps each rule as the JSON
//!   of `senvakara_monitor_core::rules::Rule`, with a seed row per default
//!   given to a subject, so defaults come exactly once and a removed one
//!   stays removed.
//! - A component gets the defaults of its kind; a component on a host also
//!   gives its app the host rules of that host (disk, memory, sign-ins,
//!   ports, accounts), once per app and host.
//! - Components added before v13 get theirs from `rules::seed_all`, run when
//!   the rules are first read.

mod rules;

#[cfg(test)]
mod tests;

pub(crate) use rules::seed_quietly;
pub use rules::{RemovedDefault, RuleEdit, RuleView};
