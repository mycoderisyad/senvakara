//! fail2ban log messages, as `/var/log/fail2ban.log` writes them after the
//! timestamp (MON-SPIKE-03, Ubuntu):
//!
//! ```text
//! fail2ban.actions        [<pid>]: NOTICE  [<jail>] Ban <addr>
//! fail2ban.actions        [<pid>]: NOTICE  [<jail>] Unban <addr>
//! fail2ban.actions        [<pid>]: NOTICE  [<jail>] Restore Ban <addr>
//! fail2ban.filter         [<pid>]: INFO    [<jail>] Found <addr> - <time>
//! fail2ban.actions        [<pid>]: WARNING [<jail>] <addr> already banned
//! ```
//!
//! The spike recorded `Found` and `already banned`; `Ban`, `Unban` and
//! `Restore Ban` are from fail2ban's documented actions, not seen. A
//! journal line (no logger prefix) is read the same way from `[<jail>]`.

use super::lines::LineOutcome;
use super::text::{address, field};
use super::{Detail, EventKind, SecurityEvent, Timestamp, MAX_FIELD_BYTES};

/// Longest jail name kept.
const MAX_JAIL_BYTES: usize = 64;

/// Turns one fail2ban message into an event.
pub(super) fn parse_fail2ban(message: &str, time: Timestamp) -> LineOutcome {
    let text = message.trim_matches(['\n', '\r', ' ']);
    let text = strip_logger(text);
    let Some(rest) = text.strip_prefix('[') else {
        return LineOutcome::Skipped;
    };
    let Some((jail, action)) = rest.split_once("] ") else {
        return LineOutcome::Skipped;
    };
    let jail_ok = !jail.is_empty()
        && jail.len() <= MAX_JAIL_BYTES
        && jail
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.@:".contains(&b));
    if !jail_ok {
        return LineOutcome::Unmatched;
    }
    let (kind, target) = if let Some(target) = action.strip_prefix("Ban ") {
        (EventKind::Banned, target)
    } else if let Some(target) = action.strip_prefix("Restore Ban ") {
        (EventKind::Banned, target)
    } else if let Some(target) = action.strip_prefix("Unban ") {
        (EventKind::Unbanned, target)
    } else {
        return LineOutcome::Skipped;
    };
    let Some(addr) = address(target.trim()) else {
        return LineOutcome::Unmatched;
    };
    let mut event = SecurityEvent::new(time, kind);
    event.address = Some(addr);
    let jail = field(jail, MAX_FIELD_BYTES, &mut event.truncated);
    event.detail = Detail::Ban { jail };
    LineOutcome::Event(event)
}

/// Drops `fail2ban.<logger> [<pid>]: <LEVEL> ` from the front, when there.
fn strip_logger(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("fail2ban.") else {
        return text;
    };
    let Some((_, after)) = rest.split_once("]: ") else {
        return text;
    };
    // The level word, padded with spaces.
    match after.split_once(' ') {
        Some((level, tail)) if level.bytes().all(|b| b.is_ascii_uppercase()) => tail.trim_start(),
        _ => text,
    }
}
