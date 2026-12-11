//! sudo messages (identifier `sudo` on Ubuntu 24.04 and Fedora 45,
//! MON-SPIKE-03), in the log format of sudoers(5):
//!
//! ```text
//! <user> : [<reason> ; ]TTY=<tty> ; PWD=<dir> ; USER=<user> ; [GROUP=... ; ]
//!     [TSID=... ; ][ENV=... ; ]COMMAND=<command>
//! pam_unix(sudo:auth): authentication failure; logname=<user> uid=...
//!     user=<user>
//! ```
//!
//! The spike saw lines without `TTY=` (no terminal) and with the reason
//! `a password is required`. `COMMAND=` is the last field and runs to the
//! end of the line, so a command holding ` ; ` stays whole. A field name
//! seen twice before it means some value (a directory name, say) carried a
//! forged field, and the line is unmatched rather than guessed.

use super::lines::LineOutcome;
use super::text::field;
use super::{
    Detail, EventKind, SecurityEvent, SudoDetail, Timestamp, MAX_COMMAND_BYTES, MAX_FIELD_BYTES,
    MAX_USER_BYTES,
};

/// Field names sudo writes before `COMMAND=`.
const FIELDS: [&str; 8] = [
    "TTY", "PWD", "USER", "GROUP", "TSID", "ENV", "CHROOT", "CWD",
];

/// Turns one sudo message into an event.
pub(super) fn parse_sudo(message: &str, time: Timestamp) -> LineOutcome {
    let text = message.trim_matches(['\n', '\r', ' ']);
    if let Some(rest) = text.strip_prefix("pam_unix(sudo:auth): authentication failure;") {
        return pam_failure(rest, time);
    }
    if text.starts_with("pam_unix(") || text.starts_with("(command continued)") {
        return LineOutcome::Skipped;
    }
    let Some((user, rest)) = text.split_once(" : ") else {
        return LineOutcome::Skipped;
    };
    let user = user.trim();
    if user.is_empty() || user.contains(char::is_whitespace) {
        return LineOutcome::Unmatched;
    }
    match fields(rest) {
        Some(event) => LineOutcome::Event(build(user, event, time)),
        None => LineOutcome::Unmatched,
    }
}

/// The fields of one line, before capping.
#[derive(Default)]
struct Raw<'a> {
    reason: Option<&'a str>,
    tty: Option<&'a str>,
    cwd: Option<&'a str>,
    target: Option<&'a str>,
    command: Option<&'a str>,
}

fn fields(mut rest: &str) -> Option<Raw<'_>> {
    let mut raw = Raw::default();
    let mut seen: Vec<&str> = Vec::new();
    let mut first = true;
    loop {
        if let Some(command) = rest.strip_prefix("COMMAND=") {
            raw.command = Some(command);
            return Some(raw);
        }
        let (item, next) = rest.split_once(" ; ")?;
        match item.split_once('=') {
            Some((name, value)) if FIELDS.contains(&name) => {
                if seen.contains(&name) {
                    return None;
                }
                seen.push(name);
                match name {
                    "TTY" => raw.tty = Some(value),
                    "PWD" | "CWD" => raw.cwd = Some(value),
                    "USER" => raw.target = Some(value),
                    _ => {}
                }
            }
            // Only the first item may be free text: the reason.
            None if first && !item.is_empty() => raw.reason = Some(item),
            _ => return None,
        }
        first = false;
        rest = next;
    }
}

fn build(user: &str, raw: Raw<'_>, time: Timestamp) -> SecurityEvent {
    let kind = match raw.reason {
        None => EventKind::SudoCommand,
        Some(reason) if reason.contains("incorrect password attempt") => EventKind::SudoAuthFailure,
        Some("a password is required") => EventKind::SudoAuthFailure,
        Some("user NOT in sudoers") => EventKind::SudoNotInSudoers,
        Some(_) => EventKind::SudoRefused,
    };
    let mut event = SecurityEvent::new(time, kind);
    let cut = &mut event.truncated;
    event.user = Some(field(user, MAX_USER_BYTES, cut));
    let detail = SudoDetail {
        target_user: raw.target.map(|v| field(v, MAX_USER_BYTES, cut)),
        command: raw.command.map(|v| field(v, MAX_COMMAND_BYTES, cut)),
        tty: raw.tty.map(|v| field(v, MAX_FIELD_BYTES, cut)),
        cwd: raw.cwd.map(|v| field(v, MAX_FIELD_BYTES, cut)),
        reason: raw.reason.map(|v| field(v, MAX_FIELD_BYTES, cut)),
    };
    event.detail = Detail::Sudo(Box::new(detail));
    event
}

/// `pam_unix(sudo:auth): authentication failure; logname=<u> uid=<n>
/// euid=0 tty=<t> ruser=<u> rhost= user=<u>`: a wrong password, logged
/// even when a later try succeeds.
fn pam_failure(rest: &str, time: Timestamp) -> LineOutcome {
    let mut user = None;
    let mut tty = None;
    for pair in rest.split_whitespace() {
        match pair.split_once('=') {
            Some(("user", value)) if !value.is_empty() => user = Some(value),
            Some(("logname", value)) if !value.is_empty() && user.is_none() => user = Some(value),
            Some(("tty", value)) if !value.is_empty() => tty = Some(value),
            _ => {}
        }
    }
    let Some(user) = user else {
        return LineOutcome::Unmatched;
    };
    let mut event = SecurityEvent::new(time, EventKind::SudoAuthFailure);
    let cut = &mut event.truncated;
    event.user = Some(field(user, MAX_USER_BYTES, cut));
    let detail = SudoDetail {
        tty: tty.map(|v| field(v, MAX_FIELD_BYTES, cut)),
        reason: Some("authentication failure".to_string()),
        ..SudoDetail::default()
    };
    event.detail = Detail::Sudo(Box::new(detail));
    LineOutcome::Event(event)
}
