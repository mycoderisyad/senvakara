//! Events and counters from the fixtures of `tests/fixtures/security`
//! (their sources are listed in `SOURCES.txt` there), and the pass line of
//! MON-IMPL-20 at the pure level.

use super::*;
use crate::logline::{FileClock, LineReader, LineSplitter, Origin};

const JOURNAL_UBUNTU: &[u8] = include_bytes!("../../tests/fixtures/security/journal-ubuntu.jsonl");
const JOURNAL_FEDORA: &[u8] = include_bytes!("../../tests/fixtures/security/journal-fedora.jsonl");
const AUTH: &[u8] = include_bytes!("../../tests/fixtures/security/auth-ubuntu.txt");
const FAIL2BAN: &[u8] = include_bytes!("../../tests/fixtures/security/fail2ban.txt");
const SS_BEFORE: &str = include_str!("../../tests/fixtures/security/ss-before.txt");
const SS_AFTER: &str = include_str!("../../tests/fixtures/security/ss-after.txt");
const KEYS_BEFORE: &str = include_str!("../../tests/fixtures/security/authorized_keys-before.txt");
const KEYS_AFTER: &str = include_str!("../../tests/fixtures/security/authorized_keys-after.txt");

/// 2026-12-11T10:00:00Z in seconds.
const TEN: i64 = 1_796_983_200;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_nanos(secs * 1_000_000_000)
}

fn lines(bytes: &[u8], mut reader: LineReader) -> Vec<LogLine> {
    let mut splitter = LineSplitter::new();
    let mut raw = splitter.push(bytes);
    raw.extend(splitter.finish());
    raw.iter()
        .filter_map(|line| reader.read(line).ok())
        .collect()
}

fn journal(bytes: &[u8]) -> Vec<LogLine> {
    lines(bytes, LineReader::journal(Origin::default()))
}

fn file(bytes: &[u8], path: &str) -> Vec<LogLine> {
    let clock = FileClock {
        read_time: at(TEN + 3600),
        utc_offset_secs: 0,
    };
    lines(
        bytes,
        LineReader::file(Origin::default(), path, clock, 0, false),
    )
}

fn events(lines: &[LogLine]) -> Vec<SecurityEvent> {
    lines
        .iter()
        .filter_map(|line| match event_from_line(line) {
            LineOutcome::Event(event) => Some(event),
            _ => None,
        })
        .collect()
}

fn kinds(events: &[SecurityEvent]) -> Vec<EventKind> {
    events.iter().map(|e| e.kind).collect()
}

#[test]
fn the_ubuntu_journal_gives_logins_failures_and_sudo() {
    let events = events(&journal(JOURNAL_UBUNTU));
    use EventKind::*;
    assert_eq!(
        kinds(&events),
        [
            LoginAccepted,
            ClosedByAuthenticatingUser,
            LoginFailed,
            LoginFailed,
            ClosedByAuthenticatingUser,
            InvalidUser,
            LoginFailed,
            ClosedByAuthenticatingUser,
            SudoCommand,
        ]
    );
    let sudo = events.last().map(|e| &e.detail);
    let Some(Detail::Sudo(detail)) = sudo else {
        panic!("no sudo detail");
    };
    assert_eq!(detail.target_user.as_deref(), Some("root"));
    assert_eq!(detail.cwd.as_deref(), Some("/home/alice"));
    assert_eq!(
        detail.command.as_deref(),
        Some("/usr/bin/systemctl restart nginx")
    );
    assert_eq!(detail.tty, None);
    assert_eq!(events[0].time, at(TEN));
}

#[test]
fn the_fedora_journal_reads_sshd_session_and_a_missing_password() {
    let events = events(&journal(JOURNAL_FEDORA));
    use EventKind::*;
    assert_eq!(
        kinds(&events),
        [LoginAccepted, SudoCommand, SudoAuthFailure]
    );
    assert_eq!(events[0].address.as_deref(), Some("2001:db8::5"));
    assert_eq!(events[0].method.as_deref(), Some("password"));
}

#[test]
fn auth_log_lines_are_read_through_their_syslog_header() {
    let mut summary = SecuritySummary::new();
    let outcomes: Vec<LineOutcome> = file(AUTH, "/var/log/auth.log")
        .iter()
        .map(|line| summary.observe_line(line))
        .collect();
    use EventKind::*;
    let got: Vec<Option<EventKind>> = outcomes
        .iter()
        .map(|o| match o {
            LineOutcome::Event(e) => Some(e.kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        got,
        [
            Some(LoginAccepted),
            Some(InvalidUser),
            Some(LoginFailed),
            Some(ClosedByAuthenticatingUser),
            Some(DisconnectedPreauth),
            Some(TooManyAuthFailures),
            Some(RootLoginRefused),
            Some(SudoCommand),
            Some(SudoNotInSudoers),
            Some(SudoAuthFailure),
            None,
            None,
            None,
        ]
    );
    assert_eq!(summary.skipped(), 2);
    assert_eq!(summary.unmatched(), 1);
    let tty = summary.sudo_uses().find_map(|e| match &e.detail {
        Detail::Sudo(d) => d.tty.clone(),
        _ => None,
    });
    assert_eq!(tty.as_deref(), Some("pts/0"));
}

#[test]
fn fail2ban_bans_and_unbans_leave_the_current_bans() {
    let mut summary = SecuritySummary::new();
    for line in file(FAIL2BAN, "/var/log/fail2ban.log") {
        summary.observe_line(&line);
    }
    let bans: Vec<(String, String)> = summary
        .current_bans()
        .into_iter()
        .map(|b| (b.jail, b.address))
        .collect();
    assert_eq!(
        bans,
        [
            ("recidive".to_string(), "198.51.100.9".to_string()),
            ("sshd".to_string(), "2001:db8::66".to_string()),
        ]
    );
    assert_eq!(summary.count(EventKind::Banned), 3);
    assert_eq!(summary.count(EventKind::Unbanned), 1);
    assert_eq!(summary.unmatched(), 1);
    assert_eq!(summary.skipped(), 2);
}

#[test]
fn failed_logins_count_attempts_once_per_connection() {
    let mut summary = SecuritySummary::new();
    for line in journal(JOURNAL_UBUNTU) {
        summary.observe_line(&line);
    }
    // Port 40022: a rejected key (1). Port 40100: two passwords and the
    // close (2). Port 33210: invalid user, its password, the close (1).
    assert_eq!(summary.failed_logins_5m(at(TEN + 120)), 4);
    assert_eq!(summary.failed_logins_5m(at(TEN + 30 + 300)), 3);
    assert_eq!(summary.failed_logins_5m(at(TEN + 92 + 300)), 0);
    let (addresses, others) = summary.top_failure_addresses(10);
    assert_eq!(
        addresses,
        [
            ("203.0.113.7".to_string(), 3),
            ("198.51.100.23".to_string(), 1)
        ]
    );
    assert_eq!(others, 0);
    let (users, _) = summary.top_failure_users(1);
    assert_eq!(users, [("root".to_string(), 3)]);
    assert_eq!(summary.accepted_logins().count(), 1);
    assert_eq!(summary.sudo_uses().count(), 1);
}

#[test]
fn summaries_of_two_periods_merge() {
    let all = journal(JOURNAL_UBUNTU);
    // Split between connections: one that spans both halves is counted
    // in each (see `SecuritySummary::merge`).
    let (first, second) = all.split_at(6);
    let mut a = SecuritySummary::new();
    let mut b = SecuritySummary::new();
    first.iter().for_each(|l| {
        a.observe_line(l);
    });
    second.iter().for_each(|l| {
        b.observe_line(l);
    });
    let mut whole = SecuritySummary::new();
    all.iter().for_each(|l| {
        whole.observe_line(l);
    });
    a.merge(&b);
    let now = at(TEN + 120);
    assert_eq!(a.failed_logins_5m(now), whole.failed_logins_5m(now));
    assert_eq!(a.top_failure_users(5), whole.top_failure_users(5));
    assert_eq!(a.recent().count(), whole.recent().count());
    assert_eq!(a.skipped(), whole.skipped());
}

#[test]
fn a_flood_of_addresses_keeps_the_tables_bounded() {
    let mut summary = SecuritySummary::new();
    for i in 0..(MAX_TOP_KEYS as u32 + 100) {
        let mut event = SecurityEvent::new(at(TEN), EventKind::InvalidUser);
        event.address = Some(std::net::Ipv6Addr::from(u128::from(i)).to_string());
        event.port = Some(1);
        event.user = Some(format!("u{i}"));
        summary.observe(&event);
    }
    let (top, others) = summary.top_failure_addresses(usize::MAX);
    assert_eq!(top.len(), MAX_TOP_KEYS);
    assert_eq!(others, 100);
    assert_eq!(summary.failed_logins_5m(at(TEN)), MAX_TOP_KEYS as u64 + 100);
    assert_eq!(summary.recent().count(), 500);
}

#[test]
fn a_100_kb_sudo_command_is_cut_and_marked() {
    let command = "A".repeat(100 * 1024);
    let message = format!("alice : TTY=pts/0 ; PWD=/tmp ; USER=root ; COMMAND=/bin/echo {command}");
    let LineOutcome::Event(event) = parse_message("sudo", &message, at(TEN)) else {
        panic!("no event");
    };
    let Detail::Sudo(detail) = &event.detail else {
        panic!("no sudo detail");
    };
    assert_eq!(
        detail.command.as_ref().map(String::len),
        Some(MAX_COMMAND_BYTES)
    );
    assert!(event.truncated);
}

#[test]
fn a_forged_sudo_field_makes_the_line_unmatched() {
    let forged = "eve : TTY=pts/0 ; PWD=/tmp/x ; USER=bob ; USER=root ; COMMAND=/bin/true";
    assert_eq!(
        parse_message("sudo", forged, at(TEN)),
        LineOutcome::Unmatched
    );
    let command = "eve : TTY=pts/0 ; PWD=/tmp ; USER=root ; COMMAND=/bin/sh -c 'a ; USER=x'";
    let LineOutcome::Event(event) = parse_message("sudo", command, at(TEN)) else {
        panic!("no event");
    };
    let Detail::Sudo(detail) = event.detail else {
        panic!("no sudo detail");
    };
    assert_eq!(detail.command.as_deref(), Some("/bin/sh -c 'a ; USER=x'"));
    assert_eq!(detail.target_user.as_deref(), Some("root"));
    for broken in [
        "eve : ",
        "eve : TTY=pts/0",
        "e ve : COMMAND=/bin/true",
        "eve : HOST=x ; COMMAND=y",
    ] {
        let outcome = parse_message("sudo", broken, at(TEN));
        assert!(!matches!(outcome, LineOutcome::Event(_)), "{broken}");
    }
}

#[test]
fn a_pam_sudo_failure_names_the_user() {
    let message = "pam_unix(sudo:auth): authentication failure; logname=carol uid=1002 \
                   euid=0 tty=/dev/pts/2 ruser=carol rhost=  user=carol";
    let LineOutcome::Event(event) = parse_message("sudo", message, at(TEN)) else {
        panic!("no event");
    };
    assert_eq!(event.kind, EventKind::SudoAuthFailure);
    assert_eq!(event.user.as_deref(), Some("carol"));
}

#[test]
fn a_cut_journal_line_marks_its_event() {
    let mut line = journal(JOURNAL_UBUNTU).remove(0);
    line.truncated = true;
    let LineOutcome::Event(event) = event_from_line(&line) else {
        panic!("no event");
    };
    assert!(event.truncated);
}

#[test]
fn the_pass_line_holds_at_the_pure_level() {
    // A failed login on a test host.
    let failed = journal(JOURNAL_UBUNTU)
        .iter()
        .map(event_from_line)
        .any(|o| matches!(o, LineOutcome::Event(e) if e.kind == EventKind::LoginFailed));
    assert!(failed);
    // A new listening port.
    let before = ListenerSnapshot::parse(SS_BEFORE);
    let after = ListenerSnapshot::parse(SS_AFTER);
    let opened: Vec<(Option<String>, Option<u16>)> = before
        .diff(&after, at(TEN))
        .into_iter()
        .filter(|e| e.kind == EventKind::ListenerOpened)
        .map(|e| (e.address, e.port))
        .collect();
    assert_eq!(opened, [(Some("*".to_string()), Some(9100))]);
    assert_ne!(before.fingerprint(), after.fingerprint());
    // A new authorised key.
    let keys_before = KeySnapshot::parse(KEYS_BEFORE);
    let keys_after = KeySnapshot::parse(KEYS_AFTER);
    let added = keys_before.diff(&keys_after, "alice", at(TEN));
    assert_eq!(kinds(&added), [EventKind::KeyAdded]);
    let accounts = AccountSnapshot::default();
    assert_ne!(
        accounts_and_keys_fingerprint(&accounts, Some(&keys_before)),
        accounts_and_keys_fingerprint(&accounts, Some(&keys_after)),
    );
}

#[test]
fn certificate_expiry_counts_whole_days() {
    let now = at(TEN);
    let day = 86_400;
    let valid = cert_expiry(at(TEN + 30 * day + 5), now, DEFAULT_CERT_WARN_DAYS);
    assert_eq!((valid.days_left, valid.state), (30, CertState::Valid));
    let soon = cert_expiry(at(TEN + 14 * day), now, DEFAULT_CERT_WARN_DAYS);
    assert_eq!((soon.days_left, soon.state), (14, CertState::Expiring));
    let gone = cert_expiry(at(TEN), now, DEFAULT_CERT_WARN_DAYS);
    assert_eq!((gone.days_left, gone.state), (0, CertState::Expired));
    let long_gone = cert_expiry(at(TEN - day - 1), now, DEFAULT_CERT_WARN_DAYS);
    assert_eq!(
        (long_gone.days_left, long_gone.state),
        (-2, CertState::Expired)
    );
}

#[test]
fn a_real_combined_read_of_ubuntu_24_04_parses_part_by_part() {
    // The combined command run under dash as uid 65534 with the groups adm
    // and systemd-journal on 2026-12-11; trimmed and scrubbed (see
    // SOURCES.txt).
    let output = include_bytes!("../../tests/fixtures/security/combined-ubuntu-24.04.txt");
    let combined = split_combined_output(output, "Ab12Cd34Ef56Gh78Ij90");
    let text = |part| combined.get(part).and_then(PartResult::text).unwrap();
    let ports = ListenerSnapshot::parse(&text(SecurityPart::Ports));
    assert_eq!((ports.listeners.len(), ports.unparsed), (9, 0));
    assert_eq!(ports.public().count(), 4, "22 and 80, IPv4 and IPv6");
    let accounts = AccountSnapshot::parse(&text(SecurityPart::Passwd), &text(SecurityPart::Group));
    assert!(accounts.uid0_accounts().is_empty(), "only root has uid 0");
    assert_eq!((accounts.accounts.len(), accounts.unparsed), (34, 0));
    let keys = combined.get(SecurityPart::Keys).unwrap();
    assert_eq!(keys.outcome, Err(Unavailable::NotFound));
    let updates = combined.get(SecurityPart::Updates).unwrap();
    assert_eq!(updates.tool, Some(UpdateTool::Apt));
    let pending = PendingUpdates::parse(UpdateTool::Apt, &text(SecurityPart::Updates));
    // apt itself said "97 upgraded, 7 newly installed": new kernel
    // packages are not updates.
    assert_eq!((pending.total, pending.security), (Some(97), 83));
    assert_eq!(pending.unparsed, 0);

    let mut summary = SecuritySummary::new();
    for line in journal(text(SecurityPart::Journal).as_bytes()) {
        summary.observe_line(&line);
    }
    assert!(summary.count(EventKind::LoginFailed) > 0);
    assert!(summary.count(EventKind::InvalidUser) > 0);
    assert!(summary.count(EventKind::LoginAccepted) > 0);
    assert!(summary.count(EventKind::SudoCommand) > 0);
    assert_eq!(summary.unmatched(), 0);
    let mut from_file = SecuritySummary::new();
    for line in file(text(SecurityPart::AuthLog).as_bytes(), AUTH_LOG_DEBIAN) {
        from_file.observe_line(&line);
    }
    assert!(from_file.count(EventKind::LoginAccepted) > 0);
    assert_eq!(from_file.unmatched(), 0);
    let mut bans = SecuritySummary::new();
    for line in file(text(SecurityPart::Fail2banLog).as_bytes(), FAIL2BAN_LOG) {
        bans.observe_line(&line);
    }
    assert_eq!(bans.unmatched(), 0);
}
