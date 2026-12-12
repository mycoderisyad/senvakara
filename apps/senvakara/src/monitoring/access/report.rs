//! What the Access tab shows of one report: the totals, the tables with their bars, the lines
//! of the two charts, and what was read of each access log.
//!
//! Paths, client addresses and reasons are text from a host: plain text, cut, never
//! interpreted. A number the logs do not hold is said to be missing, never made up.

use senvakara_app::monitoring::{
    AccessLogView, AccessReport, AgentClasses, Rotation, StatusClasses, TopList, TopRow,
};

use crate::{MonBar, MonBarList, MonLogSource, StatView};

use super::super::chart::{
    format_value, span_text, split_value, stretch_text, OffsetFn, Series, Unit,
};
use super::super::wording::{bytes, count, plain, sentence, NAME_CAP};

/// The most status codes the table lists.
const CODES_SHOWN: usize = 12;
/// The longest path or client address of a table.
const KEY_CAP: usize = 120;

/// A whole number with spaces between its thousands: "12 345".
pub(super) fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(digit);
    }
    out
}

/// `part` of `whole` as a share for a bar, 0 when there is no whole.
fn share(part: u64, whole: u64) -> f32 {
    if whole == 0 {
        0.0
    } else {
        (part as f64 / whole as f64).clamp(0.0, 1.0) as f32
    }
}

fn percent_of(part: u64, whole: u64) -> String {
    if whole == 0 {
        String::new()
    } else {
        format!("{:.1} %", part as f64 * 100.0 / whole as f64)
    }
}

/// "1 request", "12 345 requests".
fn requests_text(requests: u64) -> String {
    format!(
        "{} {}",
        grouped(requests),
        if requests == 1 { "request" } else { "requests" }
    )
}

fn stat(label: &str, value: String, unit: &str, empty: &str) -> StatView {
    StatView {
        label: label.into(),
        value: value.into(),
        unit: unit.into(),
        empty: empty.into(),
        ..StatView::default()
    }
}

/// The tiles over the tab. A tile whose number the logs do not hold says why it is empty.
pub(super) fn totals(report: &AccessReport) -> Vec<StatView> {
    let (sent, sent_unit) = split_value(Unit::Bytes, report.bytes_sent as f64);
    let errors = match report.server_error_percent {
        Some(percent) => stat("Server errors (5xx)", format!("{percent:.1}"), "%", ""),
        None => stat(
            "Server errors (5xx)",
            String::new(),
            "",
            "No request in this time range.",
        ),
    };
    let slow = match &report.response_time {
        Some(times) => {
            let (value, unit) = split_value(Unit::Millis, times.p95_ms);
            stat("Response time (95th percentile)", value, unit, "")
        }
        None => stat(
            "Response time (95th percentile)",
            String::new(),
            "",
            "Not logged by this log format.",
        ),
    };
    vec![
        stat("Requests", grouped(report.requests), "", ""),
        stat(
            "Requests per minute",
            format!("{:.1}", report.requests_per_minute),
            "/min",
            "",
        ),
        errors,
        slow,
        stat("Sent", sent, sent_unit, ""),
    ]
}

/// The response times of the range in one sentence; empty when none was logged.
pub(super) fn times_sentence(report: &AccessReport) -> String {
    let Some(times) = &report.response_time else {
        return String::new();
    };
    let ms = |value: f64| format_value(Unit::Millis, value);
    format!(
        "Response time over {} timed requests: median {}, 95th percentile {}, 99th percentile \
         {}, slowest {}, mean {}.",
        grouped(times.timed_requests),
        ms(times.p50_ms),
        ms(times.p95_ms),
        ms(times.p99_ms),
        ms(times.max_ms),
        ms(times.mean_ms)
    )
}

fn class_rows(classes: &StatusClasses, requests: u64) -> Vec<MonBar> {
    [
        ("2xx Success", classes.success, "good"),
        ("3xx Redirect", classes.redirection, ""),
        ("4xx Client error", classes.client_error, "warn"),
        ("5xx Server error", classes.server_error, "bad"),
        ("1xx Informational", classes.informational, ""),
        ("Other status", classes.other, ""),
    ]
    .into_iter()
    // The four usual classes are always listed, so a zero is seen; the rare two only when
    // they occur.
    .enumerate()
    .filter(|(index, (_, count, _))| *index < 4 || *count > 0)
    .map(|(_, (label, count, tone))| MonBar {
        label: label.into(),
        value: grouped(count).into(),
        detail: percent_of(count, requests).into(),
        share: share(count, requests),
        tone: if count == 0 { "" } else { tone }.into(),
        mono: false,
    })
    .collect()
}

fn code_rows(codes: &[(u16, u64)], requests: u64) -> Vec<MonBar> {
    codes
        .iter()
        .take(CODES_SHOWN)
        .map(|(code, count)| MonBar {
            label: code.to_string().into(),
            value: grouped(*count).into(),
            detail: percent_of(*count, requests).into(),
            share: share(*count, requests),
            tone: match code {
                500..=599 => "bad",
                400..=499 => "warn",
                _ => "",
            }
            .into(),
            mono: true,
        })
        .collect()
}

fn agent_rows(agents: &AgentClasses) -> Vec<MonBar> {
    let all = agents.browser + agents.bot + agents.tool + agents.other + agents.missing;
    [
        ("Browsers", agents.browser),
        ("Bots and crawlers", agents.bot),
        ("Tools and libraries", agents.tool),
        ("Other", agents.other),
        ("None sent", agents.missing),
    ]
    .into_iter()
    .map(|(label, count)| MonBar {
        label: label.into(),
        value: grouped(count).into(),
        detail: percent_of(count, all).into(),
        share: share(count, all),
        tone: "".into(),
        mono: false,
    })
    .collect()
}

/// "4xx 3  ·  5xx 1", or nothing when the key had no error.
fn errors_of(row: &TopRow) -> Option<String> {
    let parts: Vec<String> = [("4xx", row.client_errors), ("5xx", row.server_errors)]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(class, count)| format!("{class} {}", grouped(count)))
        .collect();
    (!parts.is_empty()).then(|| parts.join("  ·  "))
}

/// The count of a row; an estimate carries how far it can be too high.
fn count_text(row: &TopRow, exact: bool) -> String {
    if exact || row.count_error == 0 {
        grouped(row.count)
    } else {
        format!(
            "{} (at most {} too high)",
            grouped(row.count),
            grouped(row.count_error)
        )
    }
}

/// What a top table says under its rows.
fn top_note(list: &TopList, noun: &str) -> String {
    let mut parts = Vec::new();
    if list.rows.is_empty() {
        parts.push("Nothing in this time range.".to_string());
    }
    if list.other > 0 {
        parts.push(format!(
            "{} more requests came from {noun} not listed.",
            grouped(list.other)
        ));
    }
    if !list.exact {
        parts.push("The counts are estimates: more keys were seen than are tracked.".to_string());
    }
    parts.join(" ")
}

/// A table ranked by requests: paths or clients.
fn by_count(title: &str, noun: &str, list: &TopList) -> MonBarList {
    let most = list.rows.iter().map(|row| row.count).max().unwrap_or(0);
    let rows: Vec<MonBar> = list
        .rows
        .iter()
        .map(|row| {
            let mut detail: Vec<String> = errors_of(row).into_iter().collect();
            if let Some(mean) = row.mean_ms {
                detail.push(format!("mean {}", format_value(Unit::Millis, mean)));
            }
            MonBar {
                label: plain(&row.key, KEY_CAP).into(),
                value: count_text(row, list.exact).into(),
                detail: detail.join("  ·  ").into(),
                share: share(row.count, most),
                tone: if row.server_errors > 0 { "bad" } else { "" }.into(),
                mono: true,
            }
        })
        .collect();
    MonBarList {
        title: title.into(),
        note: top_note(list, noun).into(),
        rows: rows.as_slice().into(),
    }
}

/// The paths with the highest mean response time.
fn slowest(list: &TopList) -> MonBarList {
    let slowest = list
        .rows
        .iter()
        .filter_map(|row| row.mean_ms)
        .fold(0.0, f64::max);
    let rows: Vec<MonBar> = list
        .rows
        .iter()
        .map(|row| {
            let mean = row.mean_ms.unwrap_or(0.0);
            let mut detail = vec![requests_text(row.count)];
            if let Some(max) = row.max_ms {
                detail.push(format!("slowest {}", format_value(Unit::Millis, max)));
            }
            MonBar {
                label: plain(&row.key, KEY_CAP).into(),
                value: format!("mean {}", format_value(Unit::Millis, mean)).into(),
                detail: detail.join("  ·  ").into(),
                share: if slowest > 0.0 {
                    (mean / slowest).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                },
                tone: "".into(),
                mono: true,
            }
        })
        .collect();
    MonBarList {
        title: "Slowest paths".into(),
        note: if rows.is_empty() {
            "Nothing in this time range."
        } else {
            ""
        }
        .into(),
        rows: rows.as_slice().into(),
    }
}

/// Every table of the tab, in the order they are drawn. "Slowest paths" is there only when
/// the logs hold response times.
pub(super) fn lists(report: &AccessReport) -> Vec<MonBarList> {
    let codes = &report.status_codes;
    let mut all = vec![
        MonBarList {
            title: "Status classes".into(),
            note: "".into(),
            rows: class_rows(&report.status_classes, report.requests)
                .as_slice()
                .into(),
        },
        MonBarList {
            title: "Status codes".into(),
            note: if codes.len() > CODES_SHOWN {
                format!("{} more codes were seen.", codes.len() - CODES_SHOWN)
            } else if codes.is_empty() {
                "Nothing in this time range.".to_string()
            } else {
                String::new()
            }
            .into(),
            rows: code_rows(codes, report.requests).as_slice().into(),
        },
        by_count("Most requested paths", "paths", &report.top_paths),
    ];
    if let Some(list) = &report.slowest_paths {
        all.push(slowest(list));
    }
    all.push(by_count("Top clients", "clients", &report.top_clients));
    all.push(by_count(
        "Clients with the most errors (4xx and 5xx)",
        "clients",
        &report.error_clients,
    ));
    all.push(MonBarList {
        title: "User agents".into(),
        note: "".into(),
        rows: agent_rows(&report.user_agents).as_slice().into(),
    });
    all
}

/// The count of one class of status out of all of them.
type ClassPick = fn(&StatusClasses) -> u64;

/// The lines of the requests chart: one per class of status that occurs.
pub(super) fn request_series(report: &AccessReport) -> Vec<Series> {
    let picks: [(&str, ClassPick); 5] = [
        ("2xx", |classes| classes.success),
        ("3xx", |classes| classes.redirection),
        ("4xx", |classes| classes.client_error),
        ("5xx", |classes| classes.server_error),
        ("Other", |classes| classes.informational + classes.other),
    ];
    let interval_ms = i64::from(report.bucket_secs) * 1_000;
    picks
        .iter()
        .enumerate()
        .filter(|(_, (_, pick))| {
            report
                .series
                .iter()
                .any(|point| pick(&point.status_classes) > 0)
        })
        .map(|(colour, (label, pick))| Series {
            label: (*label).to_string(),
            colour,
            interval_ms,
            points: report
                .series
                .iter()
                .map(|point| {
                    (
                        point.start.unix_nanos().div_euclid(1_000_000),
                        pick(&point.status_classes) as f64,
                    )
                })
                .collect(),
        })
        .collect()
}

/// The lines of the response time chart; a bucket without a timed request is a gap. Empty
/// when no request of the range logged a time.
pub(super) fn latency_series(report: &AccessReport) -> Vec<Series> {
    if report.response_time.is_none() {
        return Vec::new();
    }
    let interval_ms = i64::from(report.bucket_secs) * 1_000;
    let line =
        |label: &str,
         colour: usize,
         pick: fn(&senvakara_app::monitoring::SeriesPoint) -> Option<f64>| Series {
            label: label.to_string(),
            colour,
            interval_ms,
            points: report
                .series
                .iter()
                .map(|point| {
                    (
                        point.start.unix_nanos().div_euclid(1_000_000),
                        pick(point).unwrap_or(f64::NAN),
                    )
                })
                .collect(),
        };
    vec![
        line("Median", 0, |point| point.p50_ms),
        line("95th percentile", 1, |point| point.p95_ms),
        line("99th percentile", 2, |point| point.p99_ms),
    ]
}

/// What was counted, over which stretch and in which pieces.
pub(super) fn summary(report: &AccessReport, offset: OffsetFn) -> String {
    let ms = |nanos: i64| nanos.div_euclid(1_000_000);
    let mut text = format!(
        "{} from {}, counted in pieces of {}.",
        requests_text(report.requests),
        stretch_text(
            ms(report.start.unix_nanos()),
            ms(report.end.unix_nanos()),
            offset
        ),
        span_text(i64::from(report.bucket_secs) * 1_000)
    );
    if report.malformed_requests > 0 {
        text.push_str(&format!(
            " {} had no request line that could be read.",
            grouped(report.malformed_requests)
        ));
    }
    if report.unreadable_lines > 0 {
        text.push_str(&format!(
            " {} did not read in the log's format and {} not counted.",
            count(report.unreadable_lines as usize, "line", "lines"),
            if report.unreadable_lines == 1 {
                "is"
            } else {
                "are"
            }
        ));
    }
    text
}

/// One access log of the read: where it is, and what was read of it or why nothing was.
pub(super) fn log_row(view: &AccessLogView, host: &str) -> MonLogSource {
    let (tone, status, note) = match (&view.reason, &view.report) {
        (Some(reason), _) => ("attention", "Not readable", sentence(reason)),
        (None, report) => {
            let mut note = format!("{} read", bytes(view.bytes_read));
            if view.window_start > 0 {
                note.push_str(", the newest part of the file: older entries were not read");
            }
            note.push('.');
            if let Some(report) = report {
                note.push_str(&format!(
                    " {} in the time range.",
                    requests_text(report.requests)
                ));
            }
            let rotation = match view.rotation {
                Rotation::NotNeeded => "",
                Rotation::Read => " The previous rotation was read too.",
                Rotation::Gzip => " The previous rotation is a gzip file and was not read.",
                Rotation::NotFound => " No previous rotation was found.",
                Rotation::NotReadable => " The previous rotation could not be read.",
            };
            note.push_str(rotation);
            ("live", "Read", note)
        }
    };
    MonLogSource {
        label: plain(&view.path, KEY_CAP).into(),
        component: "".into(),
        host: plain(host, NAME_CAP).into(),
        tone: tone.into(),
        status: status.into(),
        note: note.into(),
    }
}

#[cfg(test)]
mod tests;
