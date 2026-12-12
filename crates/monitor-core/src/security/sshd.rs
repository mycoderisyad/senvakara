//! sshd messages: identifier `sshd`, or `sshd-session` from OpenSSH 9.8 on
//! (Fedora 45, MON-SPIKE-03).
//!
//! Forms matched, with an optional ` [preauth]` at the end:
//!
//! ```text
//! Accepted <method> for <user> from <addr> port <port> ssh2[: <TYPE> <fp>...]
//! Failed <method> for [invalid user ]<user> from <addr> port <port>
//!     ssh2[: ...]
//! Invalid user <user> from <addr>[ port <port>]
//! Connection closed by {authenticating|invalid} user <user> <addr> port <port>
//! Disconnected from {authenticating|invalid} user <user> <addr> port <port>
//! Disconnecting {authenticating|invalid} user <user> <addr> port <port>:
//!     Too many authentication failures
//! Disconnecting: Too many authentication failures[ for <user>]
//! [error: ]maximum authentication attempts exceeded for [invalid user ]<user>
//!     from <addr> port <port> ssh2
//! Connection {closed|reset} by <addr> port <port>          (preauth only)
//! Disconnected from <addr> port <port>                     (preauth only)
//! Received disconnect from <addr> port <port>:<code>: <reason> (preauth only)
//! ROOT LOGIN REFUSED FROM <addr>[ port <port>]
//! ```
//!
//! The user name is whatever the client sent, so it is read from the left
//! and the address and port from the right: the last ` from <addr> port
//! <port>` that parses wins, and a name holding spaces or a fake `from`
//! stays the name.

use super::lines::LineOutcome;
use super::text::{address, field, port, split_address_port};
use super::{Detail, EventKind, SecurityEvent, Timestamp, MAX_FIELD_BYTES, MAX_USER_BYTES};

/// Authentication methods sshd names in `Accepted` and `Failed` lines
/// (sshd_config(5), `AuthenticationMethods`).
const METHODS: [&str; 8] = [
    "password",
    "publickey",
    "keyboard-interactive",
    "keyboard-interactive/pam",
    "hostbased",
    "gssapi-with-mic",
    "gssapi-keyex",
    "none",
];

/// Starts of messages about authentication. One of these that does not
/// parse is counted as unmatched; any other message is skipped.
const WATCHED_STARTS: [&str; 11] = [
    "Accepted ",
    "Failed ",
    "Invalid user ",
    "Connection closed by ",
    "Connection reset by ",
    "Disconnected from ",
    "Disconnecting ",
    "Disconnecting: ",
    "Received disconnect from ",
    "maximum authentication attempts exceeded",
    "ROOT LOGIN REFUSED",
];

const TOO_MANY: &str = "Too many authentication failures";

/// Why a message gave no event.
enum Miss {
    /// A known message that is not a security event (a normal logout).
    Skip,
    /// Not understood.
    Unknown,
}

/// Turns one sshd message into an event.
pub(super) fn parse_sshd(message: &str, time: Timestamp) -> LineOutcome {
    let text = message.trim_end_matches(['\n', '\r', ' ']);
    let (text, preauth) = match text.strip_suffix(" [preauth]") {
        Some(rest) => (rest, true),
        None => (text, false),
    };
    let text = text.strip_prefix("error: ").unwrap_or(text);
    match parse(text, preauth, time) {
        Ok(event) => LineOutcome::Event(event),
        Err(Miss::Skip) => LineOutcome::Skipped,
        Err(Miss::Unknown) if WATCHED_STARTS.iter().any(|s| text.starts_with(s)) => {
            LineOutcome::Unmatched
        }
        Err(Miss::Unknown) => LineOutcome::Skipped,
    }
}

fn parse(text: &str, preauth: bool, time: Timestamp) -> Result<SecurityEvent, Miss> {
    if let Some(rest) = text.strip_prefix("Accepted ") {
        return auth_result(rest, EventKind::LoginAccepted, time);
    }
    if let Some(rest) = text.strip_prefix("Failed ") {
        return auth_result(rest, EventKind::LoginFailed, time);
    }
    if let Some(rest) = text.strip_prefix("Invalid user ") {
        let (user, addr, port, _) =
            split_user_from(rest, true, str::is_empty).ok_or(Miss::Unknown)?;
        let mut event = with_user(time, EventKind::InvalidUser, user, addr, port);
        event.detail = login_detail(true, None, None);
        return Ok(event);
    }
    if let Some(event) = closed_by_user(text, time)? {
        return Ok(event);
    }
    if let Some(event) = too_many(text, time)? {
        return Ok(event);
    }
    if let Some(rest) = text.strip_prefix("ROOT LOGIN REFUSED FROM ") {
        let (addr, port) = match split_address_port(rest) {
            Some(("", addr, port)) => (addr, Some(port)),
            _ => (address(rest).ok_or(Miss::Unknown)?, None),
        };
        let mut event = SecurityEvent::new(time, EventKind::RootLoginRefused);
        event.user = Some("root".to_string());
        event.address = Some(addr);
        event.port = port;
        return Ok(event);
    }
    if text.starts_with("Disconnected from user ") {
        return Err(Miss::Skip);
    }
    disconnect(text, preauth, time)
}

/// `Accepted` and `Failed`: `<method> for [invalid user ]<user> from ...`.
fn auth_result(rest: &str, kind: EventKind, time: Timestamp) -> Result<SecurityEvent, Miss> {
    let (method, rest) = rest.split_once(" for ").ok_or(Miss::Unknown)?;
    if !METHODS.contains(&method) {
        return Err(Miss::Unknown);
    }
    let (invalid_user, rest) = match rest.strip_prefix("invalid user ") {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let (user, addr, port, tail) =
        split_user_from(rest, false, |tail| auth_tail(tail).is_some()).ok_or(Miss::Unknown)?;
    let key = auth_tail(tail).flatten().and_then(key_info);
    let mut event = with_user(time, kind, user, addr, port);
    event.method = Some(method.to_string());
    let (key_type, fingerprint) = key.unzip();
    event.detail = login_detail(invalid_user, key_type, fingerprint);
    Ok(event)
}

/// `Connection closed by` and `Disconnected from` an authenticating or
/// invalid user. `Ok(None)` when the message is neither.
fn closed_by_user(text: &str, time: Timestamp) -> Result<Option<SecurityEvent>, Miss> {
    const FORMS: [(&str, bool); 4] = [
        ("Connection closed by authenticating user ", false),
        ("Connection closed by invalid user ", true),
        ("Disconnected from authenticating user ", false),
        ("Disconnected from invalid user ", true),
    ];
    for (prefix, invalid_user) in FORMS {
        if let Some(rest) = text.strip_prefix(prefix) {
            let (user, addr, port) = split_address_port(rest).ok_or(Miss::Unknown)?;
            let kind = EventKind::ClosedByAuthenticatingUser;
            let mut event = with_user(time, kind, user, Some(addr), Some(port));
            event.detail = login_detail(invalid_user, None, None);
            return Ok(Some(event));
        }
    }
    Ok(None)
}

/// The forms of "too many authentication failures". `Ok(None)` when the
/// message is none of them.
fn too_many(text: &str, time: Timestamp) -> Result<Option<SecurityEvent>, Miss> {
    let kind = EventKind::TooManyAuthFailures;
    for (prefix, invalid_user) in [
        ("Disconnecting authenticating user ", false),
        ("Disconnecting invalid user ", true),
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            let rest = rest
                .strip_suffix(TOO_MANY)
                .and_then(|r| r.strip_suffix(": "))
                .ok_or(Miss::Unknown)?;
            let (user, addr, port) = split_address_port(rest).ok_or(Miss::Unknown)?;
            let mut event = with_user(time, kind, user, Some(addr), Some(port));
            event.detail = login_detail(invalid_user, None, None);
            return Ok(Some(event));
        }
    }
    if let Some(rest) = text.strip_prefix("Disconnecting: ") {
        let rest = rest.strip_prefix(TOO_MANY).ok_or(Miss::Unknown)?;
        let mut event = SecurityEvent::new(time, kind);
        match rest {
            "" => {}
            _ => {
                let user = rest.strip_prefix(" for ").ok_or(Miss::Unknown)?;
                event.user = Some(field(user, MAX_USER_BYTES, &mut event.truncated));
            }
        }
        return Ok(Some(event));
    }
    if let Some(rest) = text.strip_prefix("maximum authentication attempts exceeded for ") {
        let (invalid_user, rest) = match rest.strip_prefix("invalid user ") {
            Some(rest) => (true, rest),
            None => (false, rest),
        };
        let (user, addr, port, _) =
            split_user_from(rest, false, |tail| tail.is_empty() || tail == " ssh2")
                .ok_or(Miss::Unknown)?;
        let mut event = with_user(time, kind, user, addr, port);
        event.detail = login_detail(invalid_user, None, None);
        return Ok(Some(event));
    }
    Ok(None)
}

/// A client that left before authenticating without naming a user. The
/// same words after a session are a normal logout and skipped.
fn disconnect(text: &str, preauth: bool, time: Timestamp) -> Result<SecurityEvent, Miss> {
    let plain = [
        "Connection closed by ",
        "Connection reset by ",
        "Disconnected from ",
    ]
    .iter()
    .find_map(|prefix| text.strip_prefix(prefix));
    let (addr, port, reason) = if let Some(rest) = plain {
        match split_address_port(rest) {
            Some(("", addr, port)) => (addr, port, None),
            _ => return Err(Miss::Unknown),
        }
    } else if let Some(rest) = text.strip_prefix("Received disconnect from ") {
        let mut words = rest.splitn(3, ' ');
        let addr = words.next().and_then(address).ok_or(Miss::Unknown)?;
        if words.next() != Some("port") {
            return Err(Miss::Unknown);
        }
        let tail = words.next().ok_or(Miss::Unknown)?;
        let (port_token, after) = tail.split_once(':').ok_or(Miss::Unknown)?;
        let port = port(port_token).ok_or(Miss::Unknown)?;
        let reason = after.split_once(": ").map(|(_, reason)| reason);
        (addr, port, reason)
    } else {
        return Err(Miss::Unknown);
    };
    if !preauth {
        return Err(Miss::Skip);
    }
    let mut event = SecurityEvent::new(time, EventKind::DisconnectedPreauth);
    event.address = Some(addr);
    event.port = Some(port);
    let reason = reason
        .filter(|r| !r.is_empty())
        .map(|r| field(r, MAX_FIELD_BYTES, &mut event.truncated));
    event.detail = Detail::Disconnect { reason };
    Ok(event)
}

/// What follows the port of an `Accepted` or `Failed` line: nothing, or
/// ` ssh2` with maybe `: <key info>`. `None` when it is something else,
/// `Some(None)` without key info.
fn auth_tail(tail: &str) -> Option<Option<&str>> {
    if tail.is_empty() {
        return Some(None);
    }
    let after = tail.strip_prefix(' ')?;
    let (protocol, info) = match after.split_once(": ") {
        Some((protocol, info)) => (protocol, Some(info)),
        None => (after, None),
    };
    (protocol == "ssh2" || protocol == "ssh1").then_some(info)
}

/// Splits `<user> from <addr>[ port <port>]<tail>` at the last ` from `
/// whose right side parses and whose tail `tail_ok` accepts. The port is
/// required unless `port_optional`, and then only when nothing follows
/// the address.
fn split_user_from(
    text: &str,
    port_optional: bool,
    tail_ok: impl Fn(&str) -> bool,
) -> Option<(&str, Option<String>, Option<u16>, &str)> {
    // An empty user leaves the text starting with ` from `, which the
    // first match covers.
    let candidates = text
        .rmatch_indices(" from ")
        .map(|(at, _)| (&text[..at], &text[at + 6..]));
    for (user, after) in candidates {
        let mut words = after.splitn(4, ' ');
        let Some(addr) = words.next().and_then(address) else {
            continue;
        };
        match (words.next(), words.next(), words.next()) {
            (None, None, None) if port_optional => return Some((user, Some(addr), None, "")),
            (Some("port"), Some(token), rest) => {
                let Some(port) = port(token) else { continue };
                let tail_start = after.len() - rest.map_or(0, |r| r.len() + 1);
                let tail = &after[tail_start..];
                if tail_ok(tail) {
                    return Some((user, Some(addr), Some(port), tail));
                }
            }
            _ => continue,
        }
    }
    None
}

/// The key type and fingerprint after `ssh2: ` in a public-key line,
/// `ED25519 SHA256:...`; `None` when they do not read as such.
fn key_info(info: &str) -> Option<(String, String)> {
    let mut words = info.split(' ');
    let key_type = words.next()?;
    let fingerprint = words.next()?;
    let type_ok = !key_type.is_empty()
        && key_type.len() <= 32
        && key_type
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-');
    let fp_body = fingerprint.strip_prefix("SHA256:")?;
    let fp_ok = !fp_body.is_empty()
        && fp_body.len() <= 64
        && fp_body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b));
    (type_ok && fp_ok).then(|| (key_type.to_string(), fingerprint.to_string()))
}

fn with_user(
    time: Timestamp,
    kind: EventKind,
    user: &str,
    address: Option<String>,
    port: Option<u16>,
) -> SecurityEvent {
    let mut event = SecurityEvent::new(time, kind);
    event.user = Some(field(user, MAX_USER_BYTES, &mut event.truncated));
    event.address = address;
    event.port = port;
    event
}

fn login_detail(
    invalid_user: bool,
    key_type: Option<String>,
    fingerprint: Option<String>,
) -> Detail {
    Detail::Login {
        invalid_user,
        key_type,
        fingerprint,
    }
}

#[cfg(test)]
mod tests;
