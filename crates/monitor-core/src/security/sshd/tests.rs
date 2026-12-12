use super::*;

const T: Timestamp = Timestamp::from_unix_nanos(1_796_983_200_000_000_000);

fn event(message: &str) -> SecurityEvent {
    match parse_sshd(message, T) {
        LineOutcome::Event(event) => event,
        other => panic!("{message:?} gave {other:?}"),
    }
}

fn outcome(message: &str) -> LineOutcome {
    parse_sshd(message, T)
}

#[test]
fn an_accepted_key_login_keeps_the_key_type_and_fingerprint() {
    let e = event(
        "Accepted publickey for alice from 192.0.2.10 port 52144 ssh2: \
         ED25519 SHA256:foUxOpXukm9EMwTf3IUB7FbmjtAdvBEfs5saw2xajxY",
    );
    assert_eq!(e.kind, EventKind::LoginAccepted);
    assert_eq!(e.user.as_deref(), Some("alice"));
    assert_eq!(e.address.as_deref(), Some("192.0.2.10"));
    assert_eq!(e.port, Some(52144));
    assert_eq!(e.method.as_deref(), Some("publickey"));
    assert_eq!(
        e.detail,
        Detail::Login {
            invalid_user: false,
            key_type: Some("ED25519".into()),
            fingerprint: Some("SHA256:foUxOpXukm9EMwTf3IUB7FbmjtAdvBEfs5saw2xajxY".into()),
        }
    );
}

#[test]
fn a_certificate_login_keeps_the_key_and_drops_the_rest() {
    let e = event(
        "Accepted publickey for alice from 2001:db8::5 port 1 ssh2: ED25519-CERT \
         SHA256:abc ID alice from 192.0.2.99 port 9 (serial 4) CA ED25519 SHA256:def",
    );
    assert_eq!(e.address.as_deref(), Some("2001:db8::5"));
    assert_eq!(e.port, Some(1));
    let Detail::Login { key_type, .. } = e.detail else {
        panic!("not a login");
    };
    assert_eq!(key_type.as_deref(), Some("ED25519-CERT"));
}

#[test]
fn failed_and_invalid_user_forms_are_told_apart() {
    let e = event("Failed password for invalid user admin from 198.51.100.23 port 33210 ssh2");
    assert_eq!(e.kind, EventKind::LoginFailed);
    assert!(matches!(
        e.detail,
        Detail::Login {
            invalid_user: true,
            ..
        }
    ));
    let e = event("Invalid user admin from 198.51.100.23 port 33210");
    assert_eq!(e.kind, EventKind::InvalidUser);
    assert_eq!(e.user.as_deref(), Some("admin"));
    let e = event("Invalid user admin from 198.51.100.23");
    assert_eq!(e.port, None);
    let e = event("Failed none for invalid user  from 198.51.100.23 port 1 ssh2");
    assert_eq!(e.user.as_deref(), Some(""));
    assert_eq!(e.method.as_deref(), Some("none"));
}

#[test]
fn the_closing_and_too_many_forms_carry_user_and_address() {
    let e = event("Connection closed by authenticating user root 203.0.113.7 port 40022 [preauth]");
    assert_eq!(e.kind, EventKind::ClosedByAuthenticatingUser);
    assert_eq!(e.user.as_deref(), Some("root"));
    assert_eq!(e.port, Some(40022));
    let e = event("Disconnected from invalid user test 203.0.113.7 port 2 [preauth]");
    assert_eq!(e.kind, EventKind::ClosedByAuthenticatingUser);
    let e = event(
        "Disconnecting authenticating user root 203.0.113.52 port 41600: \
         Too many authentication failures [preauth]",
    );
    assert_eq!(e.kind, EventKind::TooManyAuthFailures);
    assert_eq!(e.address.as_deref(), Some("203.0.113.52"));
    let e = event(
        "error: maximum authentication attempts exceeded for invalid user x \
         from 203.0.113.9 port 5 ssh2 [preauth]",
    );
    assert_eq!(e.kind, EventKind::TooManyAuthFailures);
    assert_eq!(e.user.as_deref(), Some("x"));
    let e = event("Disconnecting: Too many authentication failures for root [preauth]");
    assert_eq!(e.user.as_deref(), Some("root"));
}

#[test]
fn preauth_disconnects_are_events_and_logouts_are_skipped() {
    let e = event("Received disconnect from 203.0.113.51 port 41500:11: Bye Bye [preauth]");
    assert_eq!(e.kind, EventKind::DisconnectedPreauth);
    assert_eq!(
        e.detail,
        Detail::Disconnect {
            reason: Some("Bye Bye".into())
        }
    );
    let e = event("Connection closed by 203.0.113.60 port 3 [preauth]");
    assert_eq!(e.kind, EventKind::DisconnectedPreauth);
    assert_eq!(e.user, None);
    for logout in [
        "Received disconnect from 192.0.2.10 port 52144:11: disconnected by user",
        "Disconnected from user alice 192.0.2.10 port 52144",
        "Connection closed by 192.0.2.10 port 52144",
        "pam_unix(sshd:session): session opened for user alice(uid=1000) by alice(uid=0)",
        "Server listening on 0.0.0.0 port 22.",
    ] {
        assert_eq!(outcome(logout), LineOutcome::Skipped, "{logout}");
    }
}

#[test]
fn a_refused_root_login_is_read_with_or_without_port() {
    let e = event("ROOT LOGIN REFUSED FROM 203.0.113.53 port 41700");
    assert_eq!(e.kind, EventKind::RootLoginRefused);
    assert_eq!(e.port, Some(41700));
    let e = event("ROOT LOGIN REFUSED FROM 203.0.113.53");
    assert_eq!(e.port, None);
}

#[test]
fn a_user_name_with_spaces_and_a_fake_tail_stays_the_name() {
    let e = event(
        "Failed password for invalid user a from 192.0.2.66 port 1 ssh2 \
         from 203.0.113.7 port 40100 ssh2",
    );
    assert_eq!(e.user.as_deref(), Some("a from 192.0.2.66 port 1 ssh2"));
    assert_eq!(e.address.as_deref(), Some("203.0.113.7"));
    assert_eq!(e.port, Some(40100));
    let e = event("Invalid user \"x' y\" from 203.0.113.7 port 1");
    assert_eq!(e.user.as_deref(), Some("\"x' y\""));
}

#[test]
fn control_characters_and_escapes_in_a_name_become_plain_text() {
    let e = event("Invalid user a\u{1b}[31mb\nc\u{202e}d from 203.0.113.7 port 1");
    assert_eq!(e.user.as_deref(), Some("a\\x1b[31mb\\x0ac\\u{202e}d"));
    assert!(!e.truncated);
}

#[test]
fn a_long_user_name_is_cut_and_marked() {
    let name = "x".repeat(10_000);
    let e = event(&format!("Invalid user {name} from 203.0.113.7 port 1"));
    assert_eq!(e.user.as_ref().map(String::len), Some(MAX_USER_BYTES));
    assert!(e.truncated);
}

#[test]
fn lines_that_look_like_auth_messages_but_do_not_parse_are_unmatched() {
    for line in [
        "Accepted password for root from 192.0.2.10 port 52200 sshX",
        "Accepted magic for root from 192.0.2.10 port 1 ssh2",
        "Failed password for root from not/an/address port 1 ssh2",
        "Failed password for root from 192.0.2.10 port 99999 ssh2",
        "Invalid user x from 192.0.2.10 port",
        "Accepted publickey for alice",
        "Connection closed by authenticating user",
        "Disconnecting invalid user x 192.0.2.1 port 2: Change of username",
    ] {
        assert_eq!(outcome(line), LineOutcome::Unmatched, "{line}");
    }
}

#[test]
fn truncated_lines_never_panic() {
    let full = "Accepted publickey for alice from 192.0.2.10 port 52144 ssh2: ED25519 SHA256:abc";
    for end in 0..=full.len() {
        let _ = outcome(&full[..end]);
    }
    let full = "Received disconnect from 203.0.113.51 port 41500:11: Bye [preauth]";
    for end in 0..=full.len() {
        let _ = outcome(&full[..end]);
    }
}
