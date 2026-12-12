//! Alert rules, their state, the inbox and the notification settings of
//! the Monitoring section (ADR-048, MON-IMPL-29..30). Rules, states and
//! inbox entries are JSON written by `crates/app` (the types of
//! `senvakara-monitor-core`); this crate keeps them with the columns that
//! list, cascade and seed them, and never reads inside the JSON.

mod inbox;
mod rules;
mod settings;

#[cfg(test)]
mod tests;

pub use inbox::{InboxRow, InboxSave, MAX_INBOX_EVENTS};
pub use rules::{RuleRow, RuleSave, RuleSeed, RuleStateRow, MAX_RULE_JSON_LEN};
pub use settings::{AlertSettingsRow, DEFAULT_BACKGROUND_SECS, MIN_BACKGROUND_SECS};
