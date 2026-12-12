//! The words of the uptime checks: a check's row, its last result, its incidents, its
//! availability and its history as a state bar and a line of response times.
//!
//! Names, causes and reasons come from the hub and from the addresses it asked: they are
//! plain text, cut, and never a link.

use senvakara_app::monitoring::{
    AvailabilityAnswer, CheckResult, CheckResultOutcome, CheckStatusView, CheckView, HourRow,
    IncidentRow, MaintenanceEntry, MaintenanceWindow, ResultsTier, ResultsView, Status, Target,
};

use crate::{HubCheck, HubIncident, HubWindow};

use super::super::chart::{
    moment_text, span_text, stretch_text, Interval, OffsetFn, Series, State,
};
use super::super::wording::{count, plain, sentence, NAME_CAP, SENTENCE_CAP};

/// The kinds of check, in the order of the dialog's choice.
pub(super) const KINDS: [&str; 6] = [
    "HTTP",
    "TCP port",
    "DNS",
    "Certificate",
    "Ping",
    "Heartbeat",
];

/// The time ranges of a check's history: the word in the list and the length in seconds.
pub(super) const RANGES: [(&str, i64); 4] = [
    ("Last 24 hours", 86_400),
    ("Last 7 days", 604_800),
    ("Last 30 days", 2_592_000),
    ("Last 90 days", 7_776_000),
];

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// The place of a target's kind in [`KINDS`].
pub(super) fn kind_index(target: &Target) -> usize {
    match target {
        Target::Http(_) => 0,
        Target::Tcp { .. } => 1,
        Target::Dns { .. } => 2,
        Target::Certificate { .. } => 3,
        Target::Ping { .. } => 4,
        Target::Heartbeat { .. } => 5,
    }
}

/// What a check looks at, in a few words.
pub(super) fn target_text(target: &Target) -> String {
    let text = match target {
        Target::Http(http) => http.url.clone(),
        Target::Tcp { host, port } => format!("{host} port {port}"),
        Target::Dns { name, expect } => match expect {
            Some(address) => format!("{name} resolves to {address}"),
            None => format!("{name} resolves"),
        },
        Target::Certificate { host, port, .. } => format!("{host} port {port}"),
        Target::Ping { host } => host.clone(),
        Target::Heartbeat {
            period_secs,
            grace_secs,
            ..
        } => format!(
            "A call every {}, {} of grace",
            span_text(*period_secs as i64 * 1000),
            span_text(*grace_secs as i64 * 1000)
        ),
    };
    plain(&text, SENTENCE_CAP)
}

/// "The certificate expires in 12 days."
pub(in crate::monitoring) fn days_text(days: i64) -> String {
    match days {
        0 => "The certificate expires today.".to_string(),
        days if days < 0 => format!(
            "The certificate expired {} ago.",
            count(days.unsigned_abs() as usize, "day", "days")
        ),
        days => format!(
            "The certificate expires in {}.",
            count(days as usize, "day", "days")
        ),
    }
}

/// What the last result of a check said: "Up at Dec 12 14:05:09 in 120 ms".
pub(super) fn last_text(result: &CheckResult, offset: OffsetFn) -> String {
    let at = moment_text(result.at_ms, offset);
    match &result.outcome {
        CheckResultOutcome::Up => match result.response_ms {
            Some(ms) => format!("Up at {at} in {ms} ms."),
            None => format!("Up at {at}."),
        },
        CheckResultOutcome::Down { reason } => sentence(&format!("Down at {at}: {reason}")),
        CheckResultOutcome::NotRun { reason } => sentence(&format!("Not run at {at}: {reason}")),
    }
}

/// The tone and the word of a check's state.
pub(super) fn status_word(status: Option<Status>, paused: bool) -> (&'static str, &'static str) {
    match (paused, status) {
        (true, _) => ("idle", "Paused"),
        (false, Some(Status::Up)) => ("live", "Up"),
        (false, Some(Status::Down)) => ("attention", "Down"),
        (false, Some(Status::Unknown) | None) => ("idle", "No result yet"),
    }
}

/// One check of the list. `linked` is the endpoint it stands for, as "website of Shop".
pub(super) fn check_row(
    check: &CheckView,
    status: Option<&CheckStatusView>,
    linked: Option<&str>,
    offset: OffsetFn,
) -> HubCheck {
    let paused = check.paused || status.is_some_and(|status| status.paused);
    let (tone, word) = status_word(status.map(|status| status.status), paused);
    let name = plain(&check.spec.name, NAME_CAP);
    HubCheck {
        id: check.spec.id.as_str().into(),
        name: if name.is_empty() {
            "A check without a name".into()
        } else {
            name.into()
        },
        kind: KINDS[kind_index(&check.spec.target)].into(),
        target: target_text(&check.spec.target).into(),
        tone: tone.into(),
        status: word.into(),
        last: status
            .and_then(|status| status.last.as_ref())
            .map(|last| last_text(last, offset))
            .unwrap_or_default()
            .into(),
        incident: status
            .and_then(|status| status.open_incident.as_ref())
            .map(|incident| {
                sentence(&format!(
                    "Down since {}: {}",
                    moment_text(incident.started_ms, offset),
                    incident.cause
                ))
            })
            .unwrap_or_default()
            .into(),
        days: status
            .and_then(|status| status.days_left)
            .map(days_text)
            .unwrap_or_default()
            .into(),
        linked: linked
            .map(|linked| format!("Stands for {linked}."))
            .unwrap_or_default()
            .into(),
        paused,
        heartbeat: matches!(check.spec.target, Target::Heartbeat { .. }),
    }
}

/// One incident of the open check.
pub(super) fn incident_row(incident: &IncidentRow, now_ms: i64, offset: OffsetFn) -> HubIncident {
    let failed = count(
        incident.failed_checks as usize,
        "failed check",
        "failed checks",
    );
    let (tone, state, when) = match incident.ended_ms {
        Some(ended) => (
            "idle",
            "Closed",
            format!(
                "{} ({})",
                stretch_text(incident.started_ms, ended, offset),
                span_text(ended - incident.started_ms)
            ),
        ),
        None => (
            "attention",
            "Open",
            format!(
                "Since {} ({})",
                moment_text(incident.started_ms, offset),
                span_text(now_ms - incident.started_ms)
            ),
        ),
    };
    HubIncident {
        tone: tone.into(),
        state: state.into(),
        when: when.into(),
        cause: format!("{} {failed}.", sentence(&incident.cause))
            .trim()
            .into(),
    }
}

/// The availability of a check over a range. A range without a counted result has no
/// percentage, and says so.
pub(super) fn availability_text(answer: &AvailabilityAnswer, offset: OffsetFn) -> String {
    let stretch = stretch_text(answer.from_ms, answer.to_ms, offset);
    let Some(percent) = answer.percent else {
        return format!("No result between {stretch}, so there is no availability to state.");
    };
    let rows = match answer.source {
        ResultsTier::Hour => count(answer.rows as usize, "hourly row", "hourly rows"),
        _ => count(answer.rows as usize, "result", "results"),
    };
    let counted = &answer.counted;
    let mut text = format!(
        "{percent:.2} % up between {stretch}, counted from {rows}. Down for {}",
        span_text(counted.down_ms)
    );
    if counted.maintenance_ms > 0 {
        text.push_str(&format!(
            ", {} of maintenance left out",
            span_text(counted.maintenance_ms)
        ));
    }
    if counted.no_data_ms > 0 {
        text.push_str(&format!(
            ", {} without a result left out",
            span_text(counted.no_data_ms)
        ));
    }
    text.push('.');
    text
}

fn hour_state(hour: &HourRow) -> State {
    if hour.down > 0 {
        State::Down
    } else if hour.up > 0 {
        State::Up
    } else {
        State::Unknown
    }
}

/// The history of a check as stretches of the state bar. A result stands until the next one,
/// but no longer than two and a half check intervals: after that nobody looked.
pub(super) fn intervals(view: &ResultsView, interval_ms: i64, to_ms: i64) -> Vec<Interval> {
    const HOUR_MS: i64 = 3_600_000;
    if !view.hours.is_empty() {
        return view
            .hours
            .iter()
            .map(|hour| Interval {
                from_ms: hour.hour_ms,
                to_ms: (hour.hour_ms + HOUR_MS).min(to_ms.max(hour.hour_ms)),
                state: hour_state(hour),
            })
            .collect();
    }
    let reach = (interval_ms.max(1_000) * 5) / 2;
    view.results
        .iter()
        .enumerate()
        .map(|(index, result)| {
            let next = view.results.get(index + 1).map_or(to_ms, |next| next.at_ms);
            Interval {
                from_ms: result.at_ms,
                to_ms: next.min(result.at_ms + reach).max(result.at_ms),
                state: match result.outcome {
                    CheckResultOutcome::Up => State::Up,
                    CheckResultOutcome::Down { .. } => State::Down,
                    CheckResultOutcome::NotRun { .. } => State::Unknown,
                },
            }
        })
        .collect()
}

/// The response times of a check as the line of its chart: every result while the hub still
/// has them, the mean of each hour beyond that.
pub(super) fn response_series(view: &ResultsView, interval_ms: i64) -> Vec<Series> {
    let (label, interval_ms, points): (&str, i64, Vec<(i64, f64)>) = if view.hours.is_empty() {
        (
            "Response time",
            interval_ms,
            view.results
                .iter()
                .filter_map(|result| Some((result.at_ms, f64::from(result.response_ms?))))
                .collect(),
        )
    } else {
        (
            "Response time (mean of the hour)",
            3_600_000,
            view.hours
                .iter()
                .filter_map(|hour| Some((hour.hour_ms, hour.response_mean_ms?)))
                .collect(),
        )
    };
    if points.is_empty() {
        return Vec::new();
    }
    vec![Series {
        label: label.to_string(),
        colour: 0,
        interval_ms,
        points,
    }]
}

/// What the history of the open check holds, said above it.
pub(super) fn history_note(view: &ResultsView) -> String {
    let what = if view.hours.is_empty() {
        count(view.results.len(), "result", "results")
    } else {
        format!(
            "{} (the single results of this range are no longer kept)",
            count(view.hours.len(), "hourly row", "hourly rows")
        )
    };
    if view.truncated {
        format!("Showing {what}. The range holds more than one read returns: pick a shorter one.")
    } else if view.results.is_empty() && view.hours.is_empty() {
        "The hub has no result of this check in this range.".to_string()
    } else {
        format!("Showing {what}.")
    }
}

/// One maintenance window. `check` is the name of the check it applies to; `None` for a
/// window of every check.
pub(super) fn window_row(
    index: usize,
    entry: &MaintenanceEntry,
    check: Option<&str>,
    offset: OffsetFn,
) -> HubWindow {
    let scope = match (&entry.check_id, check) {
        (None, _) => "Every check".to_string(),
        (Some(_), Some(name)) => plain(name, NAME_CAP),
        (Some(_), None) => "A check that was removed".to_string(),
    };
    let when = match entry.window {
        MaintenanceWindow::Once { start_ms, end_ms } => {
            format!("once, {}", stretch_text(start_ms, end_ms, offset))
        }
        MaintenanceWindow::Weekly {
            weekday,
            start_minute,
            duration_mins,
        } => format!(
            "weekly on {} at {:02}:{:02} UTC for {} min",
            WEEKDAYS
                .get(usize::from(weekday))
                .unwrap_or(&"an unknown day"),
            start_minute / 60,
            start_minute % 60,
            duration_mins
        ),
    };
    let label = plain(&entry.label, NAME_CAP);
    HubWindow {
        index: index as i32,
        label: if label.is_empty() {
            "Maintenance".into()
        } else {
            label.into()
        },
        detail: format!("{scope}, {when}").into(),
    }
}

/// What the list leaves out on an app's tab: its endpoints that no check stands for.
pub(super) fn unwatched_note(endpoints: usize, watched: usize) -> String {
    match endpoints.saturating_sub(watched) {
        0 => String::new(),
        n => format!(
            "{} of this app {} no check yet. Add a check and let it stand for the endpoint.",
            count(n, "endpoint", "endpoints"),
            if n == 1 { "has" } else { "have" }
        ),
    }
}

#[cfg(test)]
mod tests;
