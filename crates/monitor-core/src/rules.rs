//! Alert rules and their state machine (MON-IMPL-28, ADR-048).
//!
//! A [`Rule`] watches one signal of one subject (a component, or a host)
//! and moves through the states of MONITORING.md §6: OK, Pending, Firing
//! and No data. [`evaluate`] is the whole machine: it takes the rule, the
//! previous [`RuleState`], what was observed (or nothing) and the time, and
//! returns the new state with the [`Transition`]s it caused. It reads no
//! clock and keeps nothing outside its arguments, so the desktop, every
//! agent and the hub run the same code, and a state saved as JSON continues
//! after a restart exactly where it stopped.
//!
//! Decisions the code carries out (they are written out on [`evaluate`]):
//! silence never resolves an alert, a clock that jumps backwards restarts
//! the hold and the repeat timer instead of firing or repeating, an edited
//! rule keeps a firing alert until its new condition is judged, and a mute
//! or an acknowledge keeps the state but silences notifications.
//!
//! [`default_rules`] lists the rules a new component gets (MON-IMPL-29), and
//! [`fold_inbox`] groups transitions into inbox entries (MON-IMPL-30).

mod defaults;
mod inbox;
mod rule;
mod state;

pub use defaults::{default_rules, DefaultCondition, DefaultRule, DEFAULT_RULES};
pub use inbox::{fold_inbox, InboxEntry, INBOX_QUIET_SECS};
pub use rule::{Condition, Origin, Rule, Scope, Severity, Value};
pub use state::{evaluate, Evaluation, FiringInfo, Phase, RuleState, Transition, TransitionKind};

use serde::{Deserialize, Serialize};
use std::fmt;

use crate::model::{AppId, ComponentId, ComponentKind, Signal};

/// Milliseconds since the Unix epoch, UTC. Every time in this module is
/// one, and it always comes from the caller.
pub type UnixMs = i64;

/// Milliseconds in `secs` seconds, saturating instead of overflowing.
pub(crate) fn secs_to_ms(secs: u64) -> i64 {
    i64::try_from(secs.saturating_mul(1000)).unwrap_or(i64::MAX)
}

/// Defines an opaque string id of this module.
macro_rules! string_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

string_id!(
    /// Stable id of a rule, unique among the rules the desktop keeps.
    RuleId
);
string_id!(
    /// Name of a signal, such as `pressure.memory`. Rule signals are a wider
    /// set than [`crate::model::Signal`] (states, event counts, fingerprints);
    /// a rule signal that is also a model signal carries the same name, so
    /// `SignalName::from(Signal::MemoryPressure)` is `pressure.memory`.
    SignalName
);
string_id!(
    /// What one instance of a rule is evaluated for: the text of a
    /// [`crate::model::ComponentId`], or the text of a host id
    /// (`senvakara_core::HostId`) for the host rules of [`kinds::HOST`].
    /// Both are opaque ids made by the desktop, so they do not collide.
    SubjectId
);
string_id!(
    /// Key of a rule's kind scope: the stored name of a
    /// [`ComponentKind`] (`service.systemd`, `web_endpoint`), or
    /// [`kinds::HOST`] for host-wide rules (see [`kinds`]).
    KindKey
);

impl From<Signal> for SignalName {
    fn from(signal: Signal) -> Self {
        Self::new(signal.as_str())
    }
}

impl From<ComponentKind> for KindKey {
    fn from(kind: ComponentKind) -> Self {
        Self::new(kind.as_str())
    }
}

impl From<&ComponentId> for SubjectId {
    fn from(id: &ComponentId) -> Self {
        Self::new(id.as_str())
    }
}

/// Keys of rule kinds. Every key but [`HOST`] is the stored name of a
/// [`ComponentKind`] (`ComponentKind::as_str`). `HOST` is a rule scope of
/// its own, not a component kind of ADR-043: host-wide rules (disk, memory,
/// SSH sign-ins, listening ports) are evaluated with the host as subject.
pub mod kinds {
    pub const HOST: &str = "host";
    pub const CONTAINER: &str = "service.container";
    pub const COMPOSE: &str = "service.compose";
    pub const SYSTEMD: &str = "service.systemd";
    pub const PROCESS: &str = "service.process";
    pub const WEB_ENDPOINT: &str = "web_endpoint";
    pub const WEB_SERVER_SITE: &str = "web_server_site";
    pub const PROVIDER_DEPLOYMENT: &str = "provider_deployment";
    pub const MANAGED_DATABASE: &str = "managed_database";
    pub const REPOSITORY: &str = "repository";
    pub const ERROR_PROJECT: &str = "error_project";

    /// Every service on a host, whatever runs it.
    pub const SERVICES: &[&str] = &[CONTAINER, COMPOSE, SYSTEMD, PROCESS];
}

#[cfg(test)]
mod tests;
