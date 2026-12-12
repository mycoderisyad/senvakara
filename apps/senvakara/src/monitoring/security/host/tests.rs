use senvakara_app::monitoring::{
    EventCount, EventKind, ListenerProcess, NotReadable, PartView, Protocol, Timestamp, UpdateTool,
};
use senvakara_app::workflow::Control;
use slint::Model;

use super::super::events::tests::event;
use super::*;

fn utc(_: i64) -> i64 {
    0
}

fn part(part: SecurityPart, reason: Option<&str>) -> PartView {
    PartView {
        part,
        available: reason.is_none(),
        unavailable: None,
        reason: reason.map(str::to_string),
    }
}

/// A host that was read whole and has nothing on it.
fn read_host() -> HostSecurityView {
    HostSecurityView {
        host_id: "h1".into(),
        not_readable: None,
        reason: None,
        read_at: Some(60),
        parts: [
            SecurityPart::Ports,
            SecurityPart::Passwd,
            SecurityPart::Group,
            SecurityPart::Keys,
            SecurityPart::Updates,
            SecurityPart::Journal,
        ]
        .into_iter()
        .map(|kind| part(kind, None))
        .collect(),
        summary: Some(SummaryView {
            failed_logins_5m: 0,
            top_failure_addresses: Vec::new(),
            top_failure_users: Vec::new(),
            accepted_logins: Vec::new(),
            sudo_uses: Vec::new(),
            recent: Vec::new(),
            bans: Vec::new(),
            counts: Vec::new(),
            skipped: 0,
            unmatched: 0,
        }),
        listeners: Vec::new(),
        public_listeners: 0,
        uid0_accounts: Vec::new(),
        accounts: 24,
        keys: 2,
        updates: Some(PendingUpdates {
            tool: UpdateTool::Apt,
            total: Some(0),
            security: 0,
            packages: Vec::new(),
            advisories: None,
            unparsed: 0,
        }),
        changes: Vec::new(),
        first_read: false,
        auth_log_counted: false,
        posture: None,
        posture_checked_at: None,
    }
}

fn unreadable(view: &mut HostSecurityView, kind: SecurityPart, reason: &str) {
    for item in &mut view.parts {
        if item.part == kind {
            *item = part(kind, Some(reason));
        }
    }
}

fn listener(address: &str, port: u16, scope: AddressScope) -> Listener {
    Listener {
        protocol: Protocol::Tcp,
        address: address.into(),
        interface: None,
        port,
        scope,
        process: None,
    }
}

fn titles(host: &MonSecHost) -> Vec<String> {
    host.sections
        .iter()
        .map(|section| section.title.to_string())
        .collect()
}

fn section_of(host: &MonSecHost, title: &str) -> MonSecSection {
    host.sections
        .iter()
        .find(|section| section.title == title)
        .unwrap_or_else(|| panic!("no section {title}"))
}

fn fact(view: &HostSecurityView, label: &str) -> StatView {
    facts(view)
        .into_iter()
        .find(|fact| fact.label == label)
        .unwrap_or_else(|| panic!("no tile {label}"))
}

#[test]
fn a_host_that_was_skipped_shows_only_why() {
    let mut view = read_host();
    view.read_at = None;
    view.parts.clear();
    view.not_readable = Some(NotReadable::NotFound);
    view.reason = Some("Skipped, nothing was asked: the key needs its passphrase".into());
    let host = host_view(&view, "web-1", &utc);
    assert_eq!(host.name, "web-1");
    assert_eq!(host.tone, "idle");
    assert_eq!(
        host.status,
        "Skipped, nothing was asked: the key needs its passphrase."
    );
    assert_eq!(host.facts.row_count(), 0);
    assert_eq!(host.sections.row_count(), 0);
}

#[test]
fn a_clean_host_says_when_it_was_read_and_that_nothing_changed() {
    let host = host_view(&read_host(), "web-1", &utc);
    assert_eq!(host.tone, "live");
    assert_eq!(host.status, "Read Jan 1 00:01:00.");
    assert_eq!(
        titles(&host),
        [
            "Changes since the previous read",
            "Recent events",
            "Listening ports",
            "Pending security updates"
        ]
    );
    let changes = section_of(&host, "Changes since the previous read");
    assert_eq!(changes.note, NO_CHANGE);
    assert_eq!(changes.rows.row_count(), 0);
    assert_eq!(
        section_of(&host, "Pending security updates").note,
        "apt: 0 security updates of 0 updates pending."
    );
}

#[test]
fn the_first_read_says_there_is_nothing_to_compare_with() {
    let mut view = read_host();
    view.first_read = true;
    let host = host_view(&view, "web-1", &utc);
    assert_eq!(
        section_of(&host, "Changes since the previous read").note,
        FIRST_READ
    );
}

#[test]
fn a_part_that_did_not_come_back_is_a_reason_and_never_a_zero() {
    let mut view = read_host();
    view.summary = None;
    view.updates = None;
    unreadable(
        &mut view,
        SecurityPart::Journal,
        "The SSH and sudo journal: needs group systemd-journal (or adm)",
    );
    unreadable(
        &mut view,
        SecurityPart::Updates,
        "Pending updates: the tool is not installed",
    );
    let failed = fact(&view, "Failed logins, last 5 min");
    assert_eq!(failed.value, "");
    assert_eq!(
        failed.empty,
        "The SSH and sudo journal: needs group systemd-journal (or adm)."
    );
    assert_eq!(
        fact(&view, "Security updates pending").empty,
        "Pending updates: the tool is not installed."
    );
    // What was read still shows its number.
    assert_eq!(fact(&view, "Accounts").value, "24");
    assert_eq!(fact(&view, "Accounts").empty, "");

    let host = host_view(&view, "web-1", &utc);
    assert_eq!(host.tone, "attention");
    assert_eq!(
        host.status,
        "Read Jan 1 00:01:00. 2 parts could not be read; each says why below."
    );
    let unread = section_of(&host, "What could not be read");
    assert_eq!(unread.rows.row_count(), 2);
    assert_eq!(titles(&host)[0], "What could not be read");
    assert!(!titles(&host).contains(&"Recent events".to_string()));
}

#[test]
fn the_tiles_count_what_the_read_found() {
    let mut view = read_host();
    view.listeners = vec![
        listener("127.0.0.1", 5432, AddressScope::Loopback),
        listener("0.0.0.0", 22, AddressScope::Wildcard),
    ];
    view.public_listeners = 1;
    view.uid0_accounts = vec!["toor".into()];
    if let Some(summary) = &mut view.summary {
        summary.failed_logins_5m = 7;
    }
    let ports = fact(&view, "Ports open beyond this host");
    assert_eq!(
        (ports.value.as_str(), ports.unit.as_str()),
        ("1", "of 2 listening")
    );
    assert_eq!(fact(&view, "Accounts").unit, "1 with uid 0 besides root");
    assert_eq!(fact(&view, "Failed logins, last 5 min").value, "7");
    assert_eq!(fact(&view, "Authorized keys of the SSH user").value, "2");
    assert_eq!(fact(&view, "Posture").empty, NO_POSTURE);
}

#[test]
fn open_ports_come_before_local_ones_and_name_their_process() {
    let mut view = read_host();
    let mut local = listener("127.0.0.1", 5432, AddressScope::Loopback);
    local.process = Some(ListenerProcess {
        name: "postgres".into(),
        pid: 812,
    });
    view.listeners = vec![local, listener("0.0.0.0", 22, AddressScope::Wildcard)];
    let host = host_view(&view, "web-1", &utc);
    let rows: Vec<MonSecRow> = section_of(&host, "Listening ports").rows.iter().collect();
    assert_eq!(rows[0].mark, "Open");
    assert_eq!(rows[0].tone, "attention");
    assert_eq!(rows[0].text, "tcp 0.0.0.0:22  ·  process of another user");
    assert_eq!(rows[0].detail, "open on every address");
    assert_eq!(rows[1].mark, "Local");
    assert_eq!(rows[1].text, "tcp 127.0.0.1:5432  ·  postgres (pid 812)");
}

#[test]
fn events_are_listed_newest_first_with_their_counts_and_top_failures() {
    let mut view = read_host();
    let at = |secs: i64, kind: EventKind| {
        let mut one = event(kind);
        one.time = Timestamp::from_unix_secs(secs).unwrap();
        one
    };
    if let Some(summary) = &mut view.summary {
        summary.recent = vec![
            at(60, EventKind::LoginFailed),
            at(120, EventKind::LoginAccepted),
        ];
        summary.accepted_logins = vec![at(120, EventKind::LoginAccepted)];
        summary.counts = vec![EventCount {
            kind: EventKind::LoginFailed,
            count: 41,
        }];
        summary.top_failure_addresses = vec![("203.0.113.7".into(), 40)];
        summary.top_failure_users = vec![("root".into(), 1)];
        summary.bans = vec![(
            "sshd".into(),
            "203.0.113.7".into(),
            Timestamp::from_unix_secs(180).unwrap(),
        )];
        summary.unmatched = 3;
    }
    view.auth_log_counted = true;
    let host = host_view(&view, "web-1", &utc);
    let recent = section_of(&host, "Recent events");
    let rows: Vec<MonSecRow> = recent.rows.iter().collect();
    assert_eq!(rows[0].mark, "Login accepted");
    assert_eq!(rows[1].mark, "Login failed");
    assert_eq!(
        recent.note,
        format!("{AUTH_LOG} 3 lines of sshd, sudo or fail2ban did not read as an event.")
    );
    let counts: Vec<MonSecRow> = section_of(&host, "Events by kind").rows.iter().collect();
    assert_eq!(
        (counts[0].mark.as_str(), counts[0].text.as_str()),
        ("Login failed", "41")
    );
    let failures: Vec<MonSecRow> = section_of(&host, "Most failed logins")
        .rows
        .iter()
        .collect();
    assert_eq!(failures[0].text, "203.0.113.7");
    assert_eq!(failures[0].detail, "40 failures");
    assert_eq!(
        (failures[1].mark.as_str(), failures[1].detail.as_str()),
        ("User", "1 failure")
    );
    let bans: Vec<MonSecRow> = section_of(&host, "Current bans").rows.iter().collect();
    assert_eq!(bans[0].text, "203.0.113.7  ·  jail sshd");
    assert_eq!(bans[0].detail, "since Jan 1 00:03:00");
    assert_eq!(section_of(&host, "Accepted logins").rows.row_count(), 1);
    assert!(!titles(&host).contains(&"Uses of sudo".to_string()));
}

#[test]
fn a_long_list_shows_its_first_rows_and_counts_the_rest() {
    let mut view = read_host();
    if let Some(updates) = &mut view.updates {
        updates.security = 60;
        updates.total = None;
        updates.advisories = Some(4);
        updates.tool = UpdateTool::Dnf;
        updates.packages = (0..60).map(|n| format!("pkg-{n:02}\u{1b}[31m")).collect();
    }
    let host = host_view(&view, "web-1", &utc);
    let pending = section_of(&host, "Pending security updates");
    assert_eq!(pending.rows.row_count(), ROWS_SHOWN);
    assert_eq!(
        pending.note,
        "dnf: 60 security updates pending. 4 advisories behind them. 10 more not shown."
    );
    // A package name is text from the host: its control characters do not reach the view.
    assert_eq!(pending.rows.row_data(0).unwrap().text, "pkg-00 [31m");
}

#[test]
fn the_posture_is_the_one_checked_before_and_says_so() {
    let mut view = read_host();
    let control = |id: &str, status: Status, evidence: &str| Control {
        id: id.into(),
        status,
        evidence: evidence.into(),
    };
    view.posture = Some(Posture {
        os: None,
        controls: vec![
            control("root_login", Status::Pass, "PermitRootLogin no"),
            control("firewall", Status::Fail, "ufw inactive"),
            control("listening_ports", Status::Info, "22, 443"),
        ],
    });
    view.posture_checked_at = Some("2026-11-27T10:00:00.000Z".into());
    let score = fact(&view, "Posture");
    assert_eq!(
        (score.value.as_str(), score.unit.as_str()),
        ("1", "of 2 pass")
    );
    let host = host_view(&view, "web-1", &utc);
    let posture = section_of(&host, "Posture");
    assert_eq!(
        posture.note,
        "Checked 2026-11-27T10:00:00.000Z. The check is not run again from here."
    );
    let rows: Vec<MonSecRow> = posture.rows.iter().collect();
    assert_eq!(rows[0].mark, "Passes");
    assert_eq!(rows[0].text, "Root cannot sign in with a password");
    assert_eq!(
        (rows[1].mark.as_str(), rows[1].detail.as_str()),
        ("Fails", "ufw inactive")
    );
    assert_eq!(rows[2].mark, "Info");
}

#[test]
fn accounts_with_uid_0_besides_root_get_a_section_of_their_own() {
    let mut view = read_host();
    view.uid0_accounts = vec!["toor".into()];
    let host = host_view(&view, "web-1", &utc);
    let rows: Vec<MonSecRow> = section_of(&host, "Accounts with uid 0 besides root")
        .rows
        .iter()
        .collect();
    assert_eq!(
        (rows[0].mark.as_str(), rows[0].text.as_str()),
        ("uid 0", "toor")
    );
}
