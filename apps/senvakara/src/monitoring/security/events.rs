//! One security event in words: what happened, to whom, from where, and when.
//!
//! User names, addresses, commands and key comments are text from a host's logs, written
//! there by whoever tried to log in: plain text, cut, never interpreted.

use senvakara_app::monitoring::{AddressScope, Detail, EventKind, SecurityEvent};

use crate::MonSecRow;

use super::super::chart::{moment_text, OffsetFn};
use super::super::wording::plain;

/// The longest user name, address or fingerprint of a row.
const FIELD_CAP: usize = 96;
/// The longest command of a sudo row.
const COMMAND_CAP: usize = 240;

/// What a kind of event is called.
pub(super) fn kind_word(kind: EventKind) -> &'static str {
    match kind {
        EventKind::LoginAccepted => "Login accepted",
        EventKind::LoginFailed => "Login failed",
        EventKind::InvalidUser => "Unknown user",
        EventKind::TooManyAuthFailures => "Too many failures",
        EventKind::DisconnectedPreauth => "Left before login",
        EventKind::ClosedByAuthenticatingUser => "Closed during login",
        EventKind::RootLoginRefused => "Root login refused",
        EventKind::SudoCommand => "sudo",
        EventKind::SudoAuthFailure => "sudo, wrong password",
        EventKind::SudoNotInSudoers => "sudo, not allowed",
        EventKind::SudoRefused => "sudo refused",
        EventKind::Banned => "Banned",
        EventKind::Unbanned => "Unbanned",
        EventKind::ListenerOpened => "New listening port",
        EventKind::ListenerClosed => "Port closed",
        EventKind::AccountAdded => "Account added",
        EventKind::AccountRemoved => "Account removed",
        EventKind::Uid0Account => "Account with uid 0",
        EventKind::ShellChanged => "Login shell changed",
        EventKind::GroupMemberAdded => "Added to a group",
        EventKind::GroupMemberRemoved => "Removed from a group",
        EventKind::KeyAdded => "Authorized key added",
        EventKind::KeyRemoved => "Authorized key removed",
    }
}

/// The shape beside the word: something to look at ("attention"), a normal sign of use
/// ("live"), or something that ended ("idle").
fn kind_tone(kind: EventKind) -> &'static str {
    match kind {
        EventKind::LoginAccepted | EventKind::SudoCommand => "live",
        EventKind::DisconnectedPreauth
        | EventKind::Unbanned
        | EventKind::ListenerClosed
        | EventKind::AccountRemoved
        | EventKind::GroupMemberRemoved
        | EventKind::KeyRemoved => "idle",
        _ => "attention",
    }
}

/// Who can reach a listening port.
pub(super) fn scope_words(scope: AddressScope) -> &'static str {
    match scope {
        AddressScope::Loopback => "this host only",
        AddressScope::Wildcard => "open on every address",
        AddressScope::Specific => "open on one address",
    }
}

fn field(text: &str) -> String {
    plain(text, FIELD_CAP)
}

/// What the event says beyond its kind, as short parts.
fn parts(event: &SecurityEvent) -> Vec<String> {
    let mut parts = Vec::new();
    let listener = matches!(event.detail, Detail::Listener { .. });
    if let Some(user) = &event.user {
        parts.push(format!("user {}", field(user)));
    }
    match (&event.address, event.port, listener) {
        (Some(address), Some(port), true) => parts.push(format!("{}:{port}", field(address))),
        (Some(address), Some(port), false) => {
            parts.push(format!("from {} port {port}", field(address)));
        }
        (Some(address), None, _) => parts.push(format!("from {}", field(address))),
        (None, Some(port), _) => parts.push(format!("port {port}")),
        (None, None, _) => {}
    }
    if let Some(method) = &event.method {
        parts.push(format!("by {}", field(method)));
    }
    match &event.detail {
        Detail::None => {}
        Detail::Login {
            key_type,
            fingerprint,
            ..
        } => {
            if let Some(fingerprint) = fingerprint {
                let kind = key_type.as_deref().map(field).unwrap_or_default();
                parts.push(format!("key {kind} {}", field(fingerprint)).replace("  ", " "));
            }
        }
        Detail::Disconnect { reason } => {
            if let Some(reason) = reason {
                parts.push(field(reason));
            }
        }
        Detail::Sudo(sudo) => {
            if let Some(target) = &sudo.target_user {
                parts.push(format!("as {}", field(target)));
            }
            if let Some(command) = &sudo.command {
                parts.push(format!("ran {}", plain(command, COMMAND_CAP)));
            }
            if let Some(cwd) = &sudo.cwd {
                parts.push(format!("in {}", field(cwd)));
            }
            if let Some(reason) = &sudo.reason {
                parts.push(field(reason));
            }
        }
        Detail::Ban { jail } => parts.push(format!("jail {}", field(jail))),
        Detail::Listener {
            protocol,
            scope,
            process,
        } => {
            parts.insert(0, protocol.name().to_string());
            parts.push(scope_words(*scope).to_string());
            parts.push(match process {
                Some(process) => format!("process {}", field(process)),
                None => "process of another user".to_string(),
            });
        }
        Detail::Account { uid, shell } => {
            parts.push(format!("uid {uid}"));
            parts.push(format!("shell {}", field(shell)));
        }
        Detail::ShellChange { from, to } => {
            parts.push(format!("from {} to {}", field(from), field(to)));
        }
        Detail::Group { group } => parts.push(format!("group {}", field(group))),
        Detail::Key {
            key_type,
            fingerprint,
            comment,
        } => {
            parts.push(format!("{} {}", field(key_type), field(fingerprint)));
            if let Some(comment) = comment {
                parts.push(format!("comment {}", field(comment)));
            }
        }
    }
    if event.truncated {
        parts.push("cut".to_string());
    }
    parts
}

/// One event as a row: its kind as the word, what it says, and when.
pub(super) fn event_row(event: &SecurityEvent, offset: OffsetFn) -> MonSecRow {
    MonSecRow {
        tone: kind_tone(event.kind).into(),
        mark: kind_word(event.kind).into(),
        text: parts(event).join("  ·  ").into(),
        detail: moment_text(event.time.unix_nanos().div_euclid(1_000_000), offset).into(),
        mono: true,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use senvakara_app::monitoring::{Protocol, SudoDetail, Timestamp};

    use super::*;

    fn utc(_: i64) -> i64 {
        0
    }

    pub(crate) fn event(kind: EventKind) -> SecurityEvent {
        SecurityEvent::new(Timestamp::from_unix_secs(60).unwrap(), kind)
    }

    #[test]
    fn a_failed_login_names_the_user_the_address_and_the_time() {
        let mut failed = event(EventKind::LoginFailed);
        failed.user = Some("root".into());
        failed.address = Some("203.0.113.7".into());
        failed.port = Some(52_114);
        failed.method = Some("password".into());
        let row = event_row(&failed, &utc);
        assert_eq!(row.mark, "Login failed");
        assert_eq!(row.tone, "attention");
        assert_eq!(
            row.text,
            "user root  ·  from 203.0.113.7 port 52114  ·  by password"
        );
        assert_eq!(row.detail, "Jan 1 00:01:00");
    }

    #[test]
    fn a_user_name_from_the_log_is_plain_text_of_a_capped_length() {
        let mut hostile = event(EventKind::InvalidUser);
        hostile.user = Some(format!("a\u{1b}[2J\n{}", "x".repeat(500)));
        let row = event_row(&hostile, &utc);
        assert!(row.text.starts_with("user a [2J xxx"));
        assert!(row.text.chars().count() <= "user ".len() + FIELD_CAP);
        assert!(row.text.ends_with("..."));
    }

    #[test]
    fn a_sudo_use_says_who_ran_what_as_whom() {
        let mut sudo = event(EventKind::SudoCommand);
        sudo.user = Some("deploy".into());
        sudo.detail = Detail::Sudo(Box::new(SudoDetail {
            target_user: Some("root".into()),
            command: Some("/usr/bin/systemctl restart web".into()),
            cwd: Some("/srv/app".into()),
            ..SudoDetail::default()
        }));
        let row = event_row(&sudo, &utc);
        assert_eq!(row.tone, "live");
        assert_eq!(
            row.text,
            "user deploy  ·  as root  ·  ran /usr/bin/systemctl restart web  ·  in /srv/app"
        );
    }

    #[test]
    fn a_new_listening_port_says_who_can_reach_it_and_what_owns_it() {
        let mut opened = event(EventKind::ListenerOpened);
        opened.address = Some("0.0.0.0".into());
        opened.port = Some(8080);
        opened.detail = Detail::Listener {
            protocol: Protocol::Tcp,
            scope: AddressScope::Wildcard,
            process: None,
        };
        let row = event_row(&opened, &utc);
        assert_eq!(row.mark, "New listening port");
        assert_eq!(
            row.text,
            "tcp  ·  0.0.0.0:8080  ·  open on every address  ·  process of another user"
        );
    }

    #[test]
    fn a_new_key_shows_its_type_fingerprint_and_comment() {
        let mut added = event(EventKind::KeyAdded);
        added.detail = Detail::Key {
            key_type: "ssh-ed25519".into(),
            fingerprint: "SHA256:abc".into(),
            comment: Some("laptop".into()),
        };
        let row = event_row(&added, &utc);
        assert_eq!(row.text, "ssh-ed25519 SHA256:abc  ·  comment laptop");
        assert_eq!(row.tone, "attention");
        assert_eq!(event_row(&event(EventKind::KeyRemoved), &utc).tone, "idle");
    }

    #[test]
    fn every_kind_has_its_own_word() {
        let kinds = [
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
            EventKind::ListenerOpened,
            EventKind::ListenerClosed,
            EventKind::AccountAdded,
            EventKind::AccountRemoved,
            EventKind::Uid0Account,
            EventKind::ShellChanged,
            EventKind::GroupMemberAdded,
            EventKind::GroupMemberRemoved,
            EventKind::KeyAdded,
            EventKind::KeyRemoved,
        ];
        let words: std::collections::HashSet<&str> =
            kinds.iter().map(|kind| kind_word(*kind)).collect();
        assert_eq!(words.len(), kinds.len());
    }
}
