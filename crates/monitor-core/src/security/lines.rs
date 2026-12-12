//! From a [`LogLine`] to a security event: which parser reads it.

use super::fail2ban::parse_fail2ban;
use super::sshd::parse_sshd;
use super::sudo::parse_sudo;
use super::{LogLine, SecurityEvent, Timestamp};
use crate::logline::SourceKind;

/// What one log line gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineOutcome {
    Event(SecurityEvent),
    /// Not a security message (a session opened, a normal logout, another
    /// program).
    Skipped,
    /// It starts like a security message of a known program but did not
    /// parse: a format this version does not know, or a forged field.
    /// Counted so the UI can say some lines were not understood.
    Unmatched,
}

/// Reads one line of the journal (identifier `sshd`, `sshd-session`,
/// `sudo`, or one starting with `fail2ban`), of `auth.log` or `secure`
/// (a syslog header `<host> <program>[<pid>]: ` before the message), or of
/// `fail2ban.log` (known by its file name). Container lines are skipped.
/// The event takes the line's time and its truncation mark.
pub fn event_from_line(line: &LogLine) -> LineOutcome {
    let outcome = match line.labels.kind {
        SourceKind::Journald => match line.labels.identifier.as_deref() {
            Some(identifier) => parse_message(identifier, &line.message, line.time),
            None => LineOutcome::Skipped,
        },
        SourceKind::File => {
            let path = line.labels.path.as_deref().unwrap_or("");
            if path.ends_with("fail2ban.log") {
                parse_fail2ban(&line.message, line.time)
            } else {
                match split_syslog(&line.message) {
                    Some((identifier, message)) => parse_message(identifier, message, line.time),
                    None => LineOutcome::Skipped,
                }
            }
        }
        SourceKind::Container => LineOutcome::Skipped,
    };
    match outcome {
        LineOutcome::Event(mut event) => {
            event.truncated |= line.truncated;
            LineOutcome::Event(event)
        }
        other => other,
    }
}

/// Reads one message of a program named by its syslog identifier.
pub fn parse_message(identifier: &str, message: &str, time: Timestamp) -> LineOutcome {
    match identifier {
        "sshd" | "sshd-session" => parse_sshd(message, time),
        "sudo" => parse_sudo(message, time),
        other if other.starts_with("fail2ban") => parse_fail2ban(message, time),
        _ => LineOutcome::Skipped,
    }
}

/// Splits `<host> <program>[<pid>]: <message>` (or `<program>: `, as sudo
/// writes it to `auth.log`) into the program name and the message. Also
/// accepts the header without the host.
fn split_syslog(text: &str) -> Option<(&str, &str)> {
    let (_host, rest) = text.split_once(' ')?;
    syslog_tag(rest).or_else(|| syslog_tag(text))
}

/// `<program>[<pid>]: <message>` or `<program>: <message>`.
fn syslog_tag(text: &str) -> Option<(&str, &str)> {
    let (tag, message) = text.split_once(": ")?;
    let name = match tag.split_once('[') {
        Some((name, pid)) => {
            let digits = pid.strip_suffix(']')?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            name
        }
        None => tag,
    };
    let name_ok = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.@".contains(&b));
    name_ok.then_some((name, message))
}
