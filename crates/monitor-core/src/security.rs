//! Security events from sshd, sudo, fail2ban and host snapshots (MON-IMPL-20).
//!
//! The Security tab (MONITORING.md §3) shows failed and accepted SSH
//! logins, sudo use, bans, new listening ports, changes to accounts and
//! authorised keys, pending security updates and certificate expiry. This
//! module is the pure half: it turns text that a host printed into typed
//! values and never does I/O or reads a clock; the caller passes every
//! time.
//!
//! - Log lines ([`LogLine`] of journald or a file) become one
//!   [`SecurityEvent`] each through [`event_from_line`], or are counted as
//!   skipped (not a security message) or unmatched (looks like one, did not
//!   parse). OpenSSH and sudo change their wording between versions, so
//!   matching is strict and a miss is counted, never guessed.
//! - Snapshots ([`ListenerSnapshot`], [`AccountSnapshot`], [`KeySnapshot`],
//!   [`PendingUpdates`]) parse one command's output; comparing two yields
//!   events, and fingerprint strings ([`ListenerSnapshot::fingerprint`],
//!   [`accounts_and_keys_fingerprint`]) let a "changed" alert rule watch
//!   [`SIGNAL_LISTENING_PORTS`] and [`SIGNAL_ACCOUNTS_AND_KEYS`].
//! - [`cert_expiry`] turns a certificate's not-after time into days left;
//!   [`CertTarget::command`] reads a site's certificate with one TLS
//!   handshake on a host and [`read_cert_output`] its not-after time.
//! - [`SecuritySummary`] counts incrementally and merges: failed logins in
//!   a sliding five minutes ([`SIGNAL_FAILED_LOGINS_5M`]), top addresses
//!   and user names of failures, accepted logins, sudo use, current bans.
//! - [`SecurityReadPlan`] builds the read-only commands, none with sudo,
//!   and one combined remote command for the agentless source whose parts
//!   fail one by one with a typed [`Unavailable`] reason.
//!
//! Hostile input is expected (MONITORING.md §10): user names in failed
//! logins come from whoever connects, sudo command lines from local users.
//! Such text is kept as plain data: control and bidirectional-override
//! characters are escaped, each field is cut at a stated length and the
//! event marked [`SecurityEvent::truncated`], and no input makes a parser
//! panic. Key material is never kept: an authorised key is reduced to its
//! type, comment and SHA-256 fingerprint.

mod accounts;
mod cert;
mod command;
mod digest;
mod fail2ban;
mod keys;
mod lines;
mod ports;
mod sshd;
mod sudo;
mod summary;
mod text;
mod updates;

pub use accounts::{Account, AccountSnapshot, WATCHED_GROUPS};
pub use cert::{
    cert_expiry, cert_not_after, read_cert_output, utc_date, CertExpiry, CertFailure, CertRead,
    CertState, CertTarget, CertTargetError, CERT_HANDSHAKE_SECS, DEFAULT_CERT_WARN_DAYS,
    MAX_CERT_OUTPUT,
};
pub use command::{
    file_tail_command, group_command, keys_command, passwd_command, ports_command,
    security_journal_command, split_combined_output, updates_commands, CombinedOutput, FileTail,
    PartResult, PlanError, SecurityPart, SecurityReadPlan, Unavailable, UpdateTool,
    AUTH_LOG_DEBIAN, FAIL2BAN_LOG, SECURE_LOG_RHEL, SECURITY_IDENTIFIERS,
};
pub use keys::{accounts_and_keys_fingerprint, AuthorizedKey, KeySnapshot};
pub use lines::{event_from_line, parse_message, LineOutcome};
pub use ports::{AddressScope, Listener, ListenerProcess, ListenerSnapshot, Protocol};
pub use summary::{Ban, SecuritySummary, MAX_TOP_KEYS};
pub use updates::PendingUpdates;

use serde::{Deserialize, Serialize};

pub use crate::logline::{LogLine, Timestamp};

/// Failed SSH logins in the last five minutes, a count.
pub const SIGNAL_FAILED_LOGINS_5M: &str = "security.ssh_failed_logins_5m";
/// Fingerprint of the public listening sockets; changes when one opens or
/// closes.
pub const SIGNAL_LISTENING_PORTS: &str = "security.listening_ports";
/// Fingerprint of accounts, watched group members and authorised keys.
pub const SIGNAL_ACCOUNTS_AND_KEYS: &str = "security.accounts_and_keys";

/// Longest user name kept, in bytes. Linux names are at most 32; longer
/// ones come from scanners and are cut.
pub const MAX_USER_BYTES: usize = 64;
/// Longest sudo command line kept, in bytes.
pub const MAX_COMMAND_BYTES: usize = 2048;
/// Longest other text field kept (reason, comment, process, path).
pub const MAX_FIELD_BYTES: usize = 256;

/// One security event, from a log line or from comparing two snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityEvent {
    pub time: Timestamp,
    pub kind: EventKind,
    /// The user the event is about: who logged in or ran sudo, the account
    /// that changed, the owner of an authorised key.
    pub user: Option<String>,
    /// Remote address of an SSH event or a ban, or the local address of a
    /// listener. Kept only when it reads as an IP address or a host name.
    pub address: Option<String>,
    pub port: Option<u16>,
    /// SSH authentication method, such as `password` or `publickey`.
    pub method: Option<String>,
    pub detail: Detail,
    /// A field was cut at its length limit, or the source line was.
    pub truncated: bool,
}

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    LoginAccepted,
    LoginFailed,
    InvalidUser,
    TooManyAuthFailures,
    /// The client left before authenticating, without naming a user.
    DisconnectedPreauth,
    /// The client left while authenticating as a named user: a rejected
    /// key leaves only this line (MON-SPIKE-03).
    ClosedByAuthenticatingUser,
    RootLoginRefused,
    SudoCommand,
    SudoAuthFailure,
    SudoNotInSudoers,
    /// sudo refused for another reason it named (command not allowed).
    SudoRefused,
    Banned,
    Unbanned,
    ListenerOpened,
    ListenerClosed,
    AccountAdded,
    AccountRemoved,
    /// An account other than `root` has uid 0.
    Uid0Account,
    ShellChanged,
    GroupMemberAdded,
    GroupMemberRemoved,
    KeyAdded,
    KeyRemoved,
}

impl EventKind {
    /// A stable name for storage and the UI.
    pub fn name(self) -> &'static str {
        match self {
            EventKind::LoginAccepted => "login_accepted",
            EventKind::LoginFailed => "login_failed",
            EventKind::InvalidUser => "invalid_user",
            EventKind::TooManyAuthFailures => "too_many_auth_failures",
            EventKind::DisconnectedPreauth => "disconnected_preauth",
            EventKind::ClosedByAuthenticatingUser => "closed_by_authenticating_user",
            EventKind::RootLoginRefused => "root_login_refused",
            EventKind::SudoCommand => "sudo_command",
            EventKind::SudoAuthFailure => "sudo_auth_failure",
            EventKind::SudoNotInSudoers => "sudo_not_in_sudoers",
            EventKind::SudoRefused => "sudo_refused",
            EventKind::Banned => "banned",
            EventKind::Unbanned => "unbanned",
            EventKind::ListenerOpened => "listener_opened",
            EventKind::ListenerClosed => "listener_closed",
            EventKind::AccountAdded => "account_added",
            EventKind::AccountRemoved => "account_removed",
            EventKind::Uid0Account => "uid0_account",
            EventKind::ShellChanged => "shell_changed",
            EventKind::GroupMemberAdded => "group_member_added",
            EventKind::GroupMemberRemoved => "group_member_removed",
            EventKind::KeyAdded => "key_added",
            EventKind::KeyRemoved => "key_removed",
        }
    }

    /// An SSH authentication that did not succeed.
    pub fn is_ssh_failure(self) -> bool {
        matches!(
            self,
            EventKind::LoginFailed
                | EventKind::InvalidUser
                | EventKind::TooManyAuthFailures
                | EventKind::ClosedByAuthenticatingUser
                | EventKind::RootLoginRefused
        )
    }

    /// A sudo use, run or refused.
    pub fn is_sudo(self) -> bool {
        matches!(
            self,
            EventKind::SudoCommand
                | EventKind::SudoAuthFailure
                | EventKind::SudoNotInSudoers
                | EventKind::SudoRefused
        )
    }
}

/// The part of an event that depends on its kind.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Detail {
    #[default]
    None,
    /// An SSH authentication.
    Login {
        /// sshd said the user does not exist.
        invalid_user: bool,
        /// Key type as sshd names it (`ED25519`), for public-key logins.
        key_type: Option<String>,
        /// `SHA256:...` as sshd logs it.
        fingerprint: Option<String>,
    },
    /// Why the client left, as the client or sshd said it.
    Disconnect {
        reason: Option<String>,
    },
    Sudo(Box<SudoDetail>),
    /// A fail2ban jail.
    Ban {
        jail: String,
    },
    Listener {
        protocol: Protocol,
        scope: AddressScope,
        process: Option<String>,
    },
    Account {
        uid: u32,
        shell: String,
    },
    ShellChange {
        from: String,
        to: String,
    },
    Group {
        group: String,
    },
    Key {
        key_type: String,
        fingerprint: String,
        comment: Option<String>,
    },
}

/// The fields of a sudo log line (sudoers(5), "Log format").
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SudoDetail {
    /// The user the command ran as (`USER=`).
    pub target_user: Option<String>,
    pub command: Option<String>,
    pub tty: Option<String>,
    /// Working directory (`PWD=`).
    pub cwd: Option<String>,
    /// Why sudo refused, as it said it (`3 incorrect password attempts`).
    pub reason: Option<String>,
}

impl SecurityEvent {
    /// An event of `kind` at `time` with every other field empty.
    pub fn new(time: Timestamp, kind: EventKind) -> SecurityEvent {
        SecurityEvent {
            time,
            kind,
            user: None,
            address: None,
            port: None,
            method: None,
            detail: Detail::None,
            truncated: false,
        }
    }
}

#[cfg(test)]
mod tests;
