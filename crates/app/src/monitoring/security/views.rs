//! What the Security calls give to the desktop.

use senvakara_monitor_core::logline::Timestamp;
use senvakara_monitor_core::security::{
    Ban, CertExpiry, EventKind, Listener, PendingUpdates, SecurityEvent, SecurityPart,
    SecuritySummary, Unavailable,
};
use senvakara_workflow::Posture;
use serde::{Deserialize, Serialize};

use crate::monitoring::logs::NotReadable;

/// What the agentless read cannot see.
pub const NO_AGENT_NOTE: &str = "Changes are found by comparing with the previous read of this \
     session. Without the agent, a change made while the desktop was closed shows only in the \
     current state, not as an event.";

/// Rows kept of each list.
pub const MAX_ROWS: usize = 50;

/// Whose Security tab to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum SecurityScope {
    Host { host_id: String },
    App { app_id: String },
}

/// Whether one part of the read came back, and why not.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PartView {
    pub part: SecurityPart,
    pub available: bool,
    pub unavailable: Option<Unavailable>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventCount {
    pub kind: EventKind,
    pub count: u64,
}

/// The SSH, sudo and fail2ban events of the read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SummaryView {
    pub failed_logins_5m: u64,
    pub top_failure_addresses: Vec<(String, u64)>,
    pub top_failure_users: Vec<(String, u64)>,
    pub accepted_logins: Vec<SecurityEvent>,
    pub sudo_uses: Vec<SecurityEvent>,
    /// The newest events, newest last.
    pub recent: Vec<SecurityEvent>,
    pub bans: Vec<(String, String, Timestamp)>,
    pub counts: Vec<EventCount>,
    /// Lines that were not security messages, and lines of a known program
    /// that did not parse.
    pub skipped: u64,
    pub unmatched: u64,
}

const KINDS: [EventKind; 13] = [
    EventKind::LoginAccepted,
    EventKind::LoginFailed,
    EventKind::InvalidUser,
    EventKind::TooManyAuthFailures,
    EventKind::DisconnectedPreauth,
    EventKind::ClosedByAuthenticatingUser,
    EventKind::RootLoginRefused,
    EventKind::SudoCommand,
    EventKind::SudoAuthFailure,
    EventKind::SudoNotInSudoers,
    EventKind::SudoRefused,
    EventKind::Banned,
    EventKind::Unbanned,
];

fn last<'a>(events: impl Iterator<Item = &'a SecurityEvent>) -> Vec<SecurityEvent> {
    let all: Vec<&SecurityEvent> = events.collect();
    let skip = all.len().saturating_sub(MAX_ROWS);
    all.into_iter().skip(skip).cloned().collect()
}

impl SummaryView {
    pub fn of(summary: &SecuritySummary, now: Timestamp) -> SummaryView {
        let ban = |b: Ban| (b.jail, b.address, b.since);
        SummaryView {
            failed_logins_5m: summary.failed_logins_5m(now),
            top_failure_addresses: summary.top_failure_addresses(10).0,
            top_failure_users: summary.top_failure_users(10).0,
            accepted_logins: last(summary.accepted_logins()),
            sudo_uses: last(summary.sudo_uses()),
            recent: last(summary.recent()),
            bans: summary.current_bans().into_iter().map(ban).collect(),
            counts: KINDS
                .iter()
                .map(|&kind| EventCount {
                    kind,
                    count: summary.count(kind),
                })
                .filter(|c| c.count > 0)
                .collect(),
            skipped: summary.skipped(),
            unmatched: summary.unmatched(),
        }
    }
}

/// The Security tab of one host.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostSecurityView {
    pub host_id: String,
    /// Set when the host was not read: skipped, never prompted.
    pub not_readable: Option<NotReadable>,
    pub reason: Option<String>,
    /// Unix seconds on the host's clock when read.
    pub read_at: Option<i64>,
    pub parts: Vec<PartView>,
    pub summary: Option<SummaryView>,
    pub listeners: Vec<Listener>,
    pub public_listeners: usize,
    /// Accounts with uid 0 other than root.
    pub uid0_accounts: Vec<String>,
    pub accounts: usize,
    pub keys: usize,
    pub updates: Option<PendingUpdates>,
    /// Listener, account and key changes since the previous read of this
    /// session; empty on the first read.
    pub changes: Vec<SecurityEvent>,
    pub first_read: bool,
    /// Whether auth.log (or secure) was counted: only without the journal.
    pub auth_log_counted: bool,
    /// The posture last checked by the user, not run again here.
    pub posture: Option<Posture>,
    pub posture_checked_at: Option<String>,
}

/// Certificate expiry of a web endpoint the user added.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CertView {
    pub component_id: String,
    pub endpoint: String,
    pub expiry: Option<CertExpiry>,
    /// The certificate's not-after day, `YYYY-MM-DD` in UTC.
    pub not_after: Option<String>,
    /// The host the handshake was made from.
    pub host_id: Option<String>,
    /// Why there is no expiry; empty when there is one.
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SecurityView {
    pub hosts: Vec<HostSecurityView>,
    pub certs: Vec<CertView>,
    pub note: String,
}

/// A sentence for a part that did not come back.
pub fn part_sentence(part: SecurityPart, why: &Unavailable) -> String {
    let what = match part {
        SecurityPart::Ports => "Listening ports",
        SecurityPart::Passwd => "Accounts",
        SecurityPart::Group => "Groups",
        SecurityPart::Keys => "The SSH user's authorized keys",
        SecurityPart::Updates => "Pending updates",
        SecurityPart::Journal => "The SSH and sudo journal",
        SecurityPart::AuthLog => "auth.log",
        SecurityPart::Fail2banLog => "fail2ban.log",
    };
    let why = match why {
        Unavailable::NotInstalled => "the tool is not installed".to_string(),
        Unavailable::NotFound => "not found on the host".to_string(),
        Unavailable::NeedsRoot => "only root can read it, and Monitoring never uses sudo".into(),
        Unavailable::PermissionDenied { mode, .. } => match (part, mode) {
            (SecurityPart::Journal, _) => "needs group systemd-journal (or adm)".into(),
            (_, Some(m)) if m & 0o040 != 0 => "needs its file's group (often adm)".into(),
            _ => "not readable by the SSH user".into(),
        },
        Unavailable::Failed { message, .. } => format!(
            "the command failed{}",
            message
                .as_deref()
                .map(|m| format!(": {m}"))
                .unwrap_or_default()
        ),
        Unavailable::Incomplete => "the output stopped inside it (a cap or a time-out)".into(),
        Unavailable::Missing => "not in the output".into(),
    };
    format!("{what}: {why}")
}
