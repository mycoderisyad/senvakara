//! Payloads of the rule requests (MON-IMPL-37, ADR-048): the desktop
//! pushes the rules of a host with a version, reads their states for the
//! Alerts tab, and acknowledges or mutes an alert. Every write carries the
//! per-host secret ([`WriteAuth`]).

use serde::{Deserialize, Serialize};

use super::WriteAuth;
use crate::rules::{Rule, RuleId, RuleState, SignalName, SubjectId, UnixMs};

/// Most rules one host keeps.
pub const MAX_HOST_RULES: usize = 500;

/// Most subjects one rule may be limited to.
pub const MAX_RULE_SUBJECTS: usize = 256;

/// A rule as the agent of one host evaluates it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostRule {
    pub rule: Rule,
    /// The agent subjects the rule covers (`host`, `disk:sda1`,
    /// `unit:nginx.service`, `source:web`), translated by the desktop from
    /// the rule's scope. `None` covers every subject that reports the
    /// signal.
    #[serde(default)]
    pub subjects: Option<Vec<SubjectId>>,
}

/// Params of `rules.put`: the whole rule set of the host. Refused when
/// `version` is older than the stored set's; the same version replaces it
/// again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RulesPutParams {
    pub auth: WriteAuth,
    pub version: u64,
    pub rules: Vec<HostRule>,
}

/// Answer to `rules.put`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesPutAnswer {
    pub version: u64,
    pub rules: u32,
    /// Rules whose signal this agent does not feed; kept, never evaluated
    /// here (they stay with the desktop or the hub).
    pub unsupported: Vec<RuleId>,
}

/// Answer to `rules.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RulesGetAnswer {
    /// 0 before the first `rules.put`.
    pub version: u64,
    pub rules: Vec<RuleSummary>,
    pub states: Vec<RuleStateEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleSummary {
    pub id: RuleId,
    pub version: u32,
    pub signal: SignalName,
    pub enabled: bool,
    /// The agent feeds the rule's signal and evaluates it.
    pub supported: bool,
    pub muted_until_ms: Option<UnixMs>,
}

/// The state of one rule for one subject.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleStateEntry {
    pub rule: RuleId,
    pub state: RuleState,
}

/// Params of `alerts.ack`: acknowledge the alert of `rule` for `subject`,
/// or for every subject of the rule when `subject` is absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertAckParams {
    pub auth: WriteAuth,
    pub rule: RuleId,
    #[serde(default)]
    pub subject: Option<SubjectId>,
}

/// Params of `alerts.mute`: mute `rule` for `subject` (or every subject)
/// until `until_ms`; `until_ms` absent or null unmutes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertMuteParams {
    pub auth: WriteAuth,
    pub rule: RuleId,
    #[serde(default)]
    pub subject: Option<SubjectId>,
    #[serde(default)]
    pub until_ms: Option<UnixMs>,
}

/// Answer to `alerts.ack` and `alerts.mute`: states changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertChangeAnswer {
    pub changed: u32,
}
