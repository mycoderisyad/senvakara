//! What the Security tab shows of one host: a tile per number, and a section per list.
//!
//! A part of the read that did not come back is never drawn as zero: its tile says why, and
//! the first section lists every such part with its reason. Names, addresses, packages and
//! evidence are text from the host: plain text, cut, never interpreted.

use senvakara_app::monitoring::{
    AddressScope, HostSecurityView, Listener, PendingUpdates, SecurityPart, SummaryView,
};
use senvakara_app::workflow::{control_info, Posture, Status};

use crate::{MonSecHost, MonSecRow, MonSecSection, StatView};

use super::super::chart::{moment_text, OffsetFn};
use super::super::wording::{count, plain, sentence};
use super::events::{event_row, kind_word, scope_words};

/// The most rows of one section; the backend keeps as many of each event list.
const ROWS_SHOWN: usize = 50;
/// The longest name, address, package or piece of evidence of a row.
const FIELD_CAP: usize = 160;

const NOT_READ: &str = "Not read.";
const FIRST_READ: &str = "This is the first read of this session: there is nothing to compare \
                          with yet.";
const NO_CHANGE: &str = "No listening port, account or key changed since the previous read.";
const NO_POSTURE: &str = "No posture check is kept for this host. It is not run from here.";
const AUTH_LOG: &str = "Counted from auth.log, because the journal could not be read.";

fn field(text: &str) -> String {
    plain(text, FIELD_CAP)
}

fn row(tone: &str, mark: &str, text: String, detail: String, mono: bool) -> MonSecRow {
    MonSecRow {
        tone: tone.into(),
        mark: mark.into(),
        text: text.into(),
        detail: detail.into(),
        mono,
    }
}

fn section(title: &str, note: String, rows: Vec<MonSecRow>) -> MonSecSection {
    MonSecSection {
        title: title.into(),
        note: note.into(),
        rows: slint::ModelRc::new(slint::VecModel::from(rows)),
    }
}

/// The first rows of a list and how many it leaves out, as a note ("" when none).
fn capped<T>(items: &[T]) -> (&[T], String) {
    let shown = &items[..items.len().min(ROWS_SHOWN)];
    let left = items.len() - shown.len();
    let note = if left == 0 {
        String::new()
    } else {
        format!("{left} more not shown.")
    };
    (shown, note)
}

/// Two notes as one text; either may be empty.
fn joined(first: String, second: &str) -> String {
    match (first.is_empty(), second.is_empty()) {
        (true, _) => second.to_string(),
        (_, true) => first,
        _ => format!("{first} {second}"),
    }
}

/// Why none of `parts` came back: the reason of the first that says one.
fn missing(view: &HostSecurityView, parts: &[SecurityPart]) -> String {
    view.parts
        .iter()
        .filter(|part| parts.contains(&part.part) && !part.available)
        .find_map(|part| part.reason.as_deref())
        .map_or_else(|| NOT_READ.to_string(), sentence)
}

fn available(view: &HostSecurityView, part: SecurityPart) -> bool {
    view.parts
        .iter()
        .any(|item| item.part == part && item.available)
}

fn tile(label: &str, value: Option<(String, String)>, empty: impl FnOnce() -> String) -> StatView {
    let (value, unit, empty) = match value {
        Some((value, unit)) => (value, unit, String::new()),
        None => (String::new(), String::new(), empty()),
    };
    StatView {
        label: label.into(),
        value: value.into(),
        unit: unit.into(),
        empty: empty.into(),
        ..StatView::default()
    }
}

/// How many scored controls pass, of how many: "7" and "of 9 pass".
fn posture_score(posture: &Posture) -> (String, String) {
    let scored: Vec<_> = posture
        .controls
        .iter()
        .filter(|control| control_info(&control.id).is_some_and(|info| info.scored))
        .collect();
    let passed = scored
        .iter()
        .filter(|control| control.status == Status::Pass)
        .count();
    (passed.to_string(), format!("of {} pass", scored.len()))
}

/// The tiles of a host, in the order they are drawn.
pub(super) fn facts(view: &HostSecurityView) -> Vec<StatView> {
    let events = [SecurityPart::Journal, SecurityPart::AuthLog];
    vec![
        tile(
            "Failed logins, last 5 min",
            view.summary
                .as_ref()
                .map(|summary| (summary.failed_logins_5m.to_string(), String::new())),
            || missing(view, &events),
        ),
        tile(
            "Ports open beyond this host",
            available(view, SecurityPart::Ports).then(|| {
                (
                    view.public_listeners.to_string(),
                    format!("of {} listening", view.listeners.len()),
                )
            }),
            || missing(view, &[SecurityPart::Ports]),
        ),
        tile(
            "Accounts",
            available(view, SecurityPart::Passwd).then(|| {
                let extra = view.uid0_accounts.len();
                let unit = if extra == 0 {
                    "none with uid 0 besides root".to_string()
                } else {
                    format!("{extra} with uid 0 besides root")
                };
                (view.accounts.to_string(), unit)
            }),
            || missing(view, &[SecurityPart::Passwd]),
        ),
        tile(
            "Authorized keys of the SSH user",
            available(view, SecurityPart::Keys).then(|| (view.keys.to_string(), String::new())),
            || missing(view, &[SecurityPart::Keys]),
        ),
        tile(
            "Security updates pending",
            view.updates.as_ref().map(|updates| {
                (
                    updates.security.to_string(),
                    updates.tool.name().to_string(),
                )
            }),
            || missing(view, &[SecurityPart::Updates]),
        ),
        tile("Posture", view.posture.as_ref().map(posture_score), || {
            NO_POSTURE.to_string()
        }),
    ]
}

/// What a part of the read is called when the backend gives no sentence for it.
fn part_word(part: SecurityPart) -> &'static str {
    match part {
        SecurityPart::Ports => "Listening ports",
        SecurityPart::Passwd => "Accounts",
        SecurityPart::Group => "Groups",
        SecurityPart::Keys => "The SSH user's authorized keys",
        SecurityPart::Updates => "Pending updates",
        SecurityPart::Journal => "The SSH and sudo journal",
        SecurityPart::AuthLog => "auth.log",
        SecurityPart::Fail2banLog => "fail2ban.log",
    }
}

/// Every part that did not come back, with its reason.
fn unread(view: &HostSecurityView) -> Option<MonSecSection> {
    let rows: Vec<MonSecRow> = view
        .parts
        .iter()
        .filter(|part| !part.available)
        .map(|part| {
            let reason = part
                .reason
                .as_deref()
                .map_or_else(|| format!("{}: not read.", part_word(part.part)), sentence);
            row("idle", "Not read", reason, String::new(), false)
        })
        .collect();
    (!rows.is_empty()).then(|| section("What could not be read", String::new(), rows))
}

fn changes(view: &HostSecurityView, offset: OffsetFn) -> MonSecSection {
    let (shown, left) = capped(&view.changes);
    let note = if view.first_read {
        FIRST_READ
    } else if view.changes.is_empty() {
        NO_CHANGE
    } else {
        ""
    };
    section(
        "Changes since the previous read",
        joined(left, note),
        shown.iter().map(|event| event_row(event, offset)).collect(),
    )
}

/// The sections counted from the SSH, sudo and fail2ban events.
fn event_sections(
    view: &HostSecurityView,
    summary: &SummaryView,
    offset: OffsetFn,
    out: &mut Vec<MonSecSection>,
) {
    // The backend keeps each list newest last; the tab shows the newest first.
    let newest_first = |events: &[senvakara_app::monitoring::SecurityEvent]| {
        events
            .iter()
            .rev()
            .take(ROWS_SHOWN)
            .map(|event| event_row(event, offset))
            .collect::<Vec<_>>()
    };
    let mut notes = Vec::new();
    if view.auth_log_counted {
        notes.push(AUTH_LOG.to_string());
    }
    if summary.unmatched > 0 {
        notes.push(format!(
            "{} of sshd, sudo or fail2ban did not read as an event.",
            count(summary.unmatched as usize, "line", "lines")
        ));
    }
    if summary.recent.is_empty() {
        notes.push("No SSH, sudo or fail2ban event in what was read.".to_string());
    }
    out.push(section(
        "Recent events",
        notes.join(" "),
        newest_first(&summary.recent),
    ));
    if !summary.counts.is_empty() {
        let rows = summary
            .counts
            .iter()
            .map(|item| {
                row(
                    "idle",
                    kind_word(item.kind),
                    item.count.to_string(),
                    String::new(),
                    false,
                )
            })
            .collect();
        out.push(section("Events by kind", String::new(), rows));
    }
    let failures: Vec<MonSecRow> = summary
        .top_failure_addresses
        .iter()
        .map(|(address, failures)| ("Address", address, failures))
        .chain(
            summary
                .top_failure_users
                .iter()
                .map(|(user, failures)| ("User", user, failures)),
        )
        .map(|(mark, name, failures)| {
            row(
                "attention",
                mark,
                field(name),
                count(*failures as usize, "failure", "failures"),
                true,
            )
        })
        .collect();
    if !failures.is_empty() {
        out.push(section("Most failed logins", String::new(), failures));
    }
    if !summary.accepted_logins.is_empty() {
        out.push(section(
            "Accepted logins",
            String::new(),
            newest_first(&summary.accepted_logins),
        ));
    }
    if !summary.sudo_uses.is_empty() {
        out.push(section(
            "Uses of sudo",
            String::new(),
            newest_first(&summary.sudo_uses),
        ));
    }
    if !summary.bans.is_empty() {
        let (shown, left) = capped(&summary.bans);
        let rows = shown
            .iter()
            .map(|(jail, address, since)| {
                row(
                    "attention",
                    "Banned",
                    format!("{}  ·  jail {}", field(address), field(jail)),
                    format!(
                        "since {}",
                        moment_text(since.unix_nanos().div_euclid(1_000_000), offset)
                    ),
                    true,
                )
            })
            .collect();
        out.push(section("Current bans", left, rows));
    }
}

fn listener_row(listener: &Listener) -> MonSecRow {
    let (tone, mark) = match listener.scope {
        AddressScope::Loopback => ("idle", "Local"),
        AddressScope::Wildcard | AddressScope::Specific => ("attention", "Open"),
    };
    let process = listener.process.as_ref().map_or_else(
        || "process of another user".to_string(),
        |process| format!("{} (pid {})", field(&process.name), process.pid),
    );
    row(
        tone,
        mark,
        format!("{}  ·  {process}", field(&listener.label())),
        scope_words(listener.scope).to_string(),
        true,
    )
}

fn listeners(view: &HostSecurityView) -> MonSecSection {
    // What anyone can reach comes first.
    let mut sorted: Vec<&Listener> = view.listeners.iter().collect();
    sorted.sort_by_key(|listener| listener.scope == AddressScope::Loopback);
    let (shown, left) = capped(&sorted);
    section(
        "Listening ports",
        left,
        shown
            .iter()
            .map(|listener| listener_row(listener))
            .collect(),
    )
}

fn uid0(view: &HostSecurityView) -> MonSecSection {
    let (shown, left) = capped(&view.uid0_accounts);
    let rows = shown
        .iter()
        .map(|name| row("attention", "uid 0", field(name), String::new(), true))
        .collect();
    section("Accounts with uid 0 besides root", left, rows)
}

fn updates(updates: &PendingUpdates) -> MonSecSection {
    let mut notes = vec![match updates.total {
        Some(total) => format!(
            "{}: {} of {} pending.",
            updates.tool.name(),
            count(updates.security, "security update", "security updates"),
            count(total, "update", "updates")
        ),
        None => format!(
            "{}: {} pending.",
            updates.tool.name(),
            count(updates.security, "security update", "security updates")
        ),
    }];
    if let Some(advisories) = updates.advisories {
        notes.push(format!(
            "{} behind them.",
            count(advisories, "advisory", "advisories")
        ));
    }
    if updates.unparsed > 0 {
        notes.push(format!(
            "{} of the tool did not read.",
            count(updates.unparsed, "line", "lines")
        ));
    }
    let (shown, left) = capped(&updates.packages);
    if !left.is_empty() {
        notes.push(left);
    }
    let rows = shown
        .iter()
        .map(|package| row("attention", "Security", field(package), String::new(), true))
        .collect();
    section("Pending security updates", notes.join(" "), rows)
}

fn posture(posture: &Posture, checked_at: Option<&str>) -> MonSecSection {
    let rows = posture
        .controls
        .iter()
        .map(|control| {
            let (tone, mark) = match control.status {
                Status::Pass => ("live", "Passes"),
                Status::Fail => ("attention", "Fails"),
                Status::Unknown => ("idle", "Unknown"),
                Status::Info => ("idle", "Info"),
            };
            let label = control_info(&control.id)
                .map_or_else(|| field(&control.id), |info| info.label.to_string());
            row(tone, mark, label, field(&control.evidence), false)
        })
        .collect();
    let note = match checked_at {
        Some(at) => format!(
            "Checked {}. The check is not run again from here.",
            plain(at, 40)
        ),
        None => "The check is not run again from here.".to_string(),
    };
    section("Posture", note, rows)
}

/// One host of the tab. `name` is the host's name in the app; a host that was not read shows
/// only why.
pub(super) fn host_view(view: &HostSecurityView, name: &str, offset: OffsetFn) -> MonSecHost {
    let empty = |tone: &str, status: String| MonSecHost {
        name: name.into(),
        tone: tone.into(),
        status: status.into(),
        facts: slint::ModelRc::new(slint::VecModel::<StatView>::default()),
        sections: slint::ModelRc::new(slint::VecModel::<MonSecSection>::default()),
    };
    if view.not_readable.is_some() || view.read_at.is_none() {
        let reason = view
            .reason
            .as_deref()
            .map_or_else(|| NOT_READ.to_string(), sentence);
        return empty("idle", reason);
    }
    let mut sections = Vec::new();
    sections.extend(unread(view));
    sections.push(changes(view, offset));
    if let Some(summary) = &view.summary {
        event_sections(view, summary, offset, &mut sections);
    }
    if available(view, SecurityPart::Ports) {
        sections.push(listeners(view));
    }
    if !view.uid0_accounts.is_empty() {
        sections.push(uid0(view));
    }
    if let Some(pending) = &view.updates {
        sections.push(updates(pending));
    }
    if let Some(checked) = &view.posture {
        sections.push(posture(checked, view.posture_checked_at.as_deref()));
    }
    let unread = view.parts.iter().filter(|part| !part.available).count();
    let read_at = view
        .read_at
        .map(|at| moment_text(at.saturating_mul(1_000), offset))
        .unwrap_or_default();
    let (tone, status) = if unread == 0 {
        ("live", format!("Read {read_at}."))
    } else {
        (
            "attention",
            format!(
                "Read {read_at}. {} could not be read; each says why below.",
                count(unread, "part", "parts")
            ),
        )
    };
    MonSecHost {
        facts: slint::ModelRc::new(slint::VecModel::from(facts(view))),
        sections: slint::ModelRc::new(slint::VecModel::from(sections)),
        ..empty(tone, status)
    }
}

#[cfg(test)]
mod tests;
