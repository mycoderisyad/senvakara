//! The words of error tracking: an issue's row and facts, an event with its stack trace,
//! breadcrumbs, tags and request, and what the hub or this app left out.
//!
//! Everything here was sent by an application (titles, messages, file names, code lines,
//! breadcrumbs, tags, URLs): it is untrusted. Every piece goes through `plain` with a cap,
//! is shown as text and is never opened as a link.

use senvakara_app::monitoring::error_event::{
    Breadcrumb, Event, Exception, Frame, Level, RequestInfo,
};
use senvakara_app::monitoring::{
    EventSummary, EventView, IssuePage, IssueRow, IssueState, ProjectView,
};

use crate::{ErrEvent, ErrException, ErrFrame, ErrIssue, ErrPair};

use super::super::chart::{moment_text, OffsetFn};
use super::super::wording::{bytes, count, plain, NAME_CAP, SENTENCE_CAP};

/// The states the list can be narrowed to, in the order of the choice; the last is every
/// state.
pub(super) const STATES: [(&str, Option<IssueState>); 4] = [
    ("Unresolved", Some(IssueState::Unresolved)),
    ("Resolved", Some(IssueState::Resolved)),
    ("Ignored", Some(IssueState::Ignored)),
    ("Every state", None),
];

/// The orders of the list.
pub(super) const SORTS: [&str; 2] = ["Last seen first", "Most events first"];

/// Issues asked for at a time.
pub(super) const PAGE: u32 = 50;
/// The most frames of one stack trace, breadcrumbs and pairs that are shown.
const MAX_FRAMES: usize = 100;
const MAX_CRUMBS: usize = 100;
const MAX_PAIRS: usize = 60;
/// The longest line of code and value of a pair.
const CODE_CAP: usize = 240;

pub(super) fn level_word(level: Level) -> &'static str {
    match level {
        Level::Fatal => "Fatal",
        Level::Error => "Error",
        Level::Warning => "Warning",
        Level::Info => "Info",
        Level::Debug => "Debug",
    }
}

/// The tone and the word of an issue's state. `errors.slint` knows the three words.
pub(super) fn state_word(state: IssueState) -> (&'static str, &'static str) {
    match state {
        IssueState::Unresolved => ("attention", "Unresolved"),
        IssueState::Resolved => ("live", "Resolved"),
        IssueState::Ignored => ("idle", "Ignored"),
    }
}

/// "1,204 events"
pub(super) fn events_text(events: u64) -> String {
    let digits = events.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{grouped} {}", if events == 1 { "event" } else { "events" })
}

fn title_of(text: &str) -> String {
    let title = plain(text, SENTENCE_CAP);
    if title.is_empty() {
        "An error without a title".to_string()
    } else {
        title
    }
}

/// One issue of the list.
pub(super) fn issue_row(row: &IssueRow, offset: OffsetFn) -> ErrIssue {
    let issue = &row.issue;
    let (tone, state) = state_word(issue.state);
    ErrIssue {
        id: row.id.to_string().into(),
        tone: tone.into(),
        state: state.into(),
        level: level_word(issue.level).into(),
        title: title_of(&issue.title).into(),
        culprit: plain(&issue.culprit, SENTENCE_CAP).into(),
        count: events_text(issue.count).into(),
        seen: format!(
            "Last {}  ·  first {}",
            moment_text(issue.last_seen_ms, offset),
            moment_text(issue.first_seen_ms, offset)
        )
        .into(),
    }
}

/// What is under the list: which issues it shows, or that there are none.
pub(super) fn page_note(page: &IssuePage, filtered: bool) -> String {
    if page.issues.is_empty() {
        return match (page.offset, filtered) {
            (0, false) => "No issue yet. An issue appears when an application sends its first \
                           error to a DSN of this project."
                .to_string(),
            (0, true) => "No issue matches.".to_string(),
            _ => "No more issues.".to_string(),
        };
    }
    let mut text = format!(
        "Issues {} to {}",
        page.offset + 1,
        page.offset as usize + page.issues.len()
    );
    if page.capped {
        text.push_str(". The hub lists no more than these for one filter: narrow it to see others");
    }
    text.push('.');
    text
}

/// The facts of the open issue, one sentence each.
pub(super) fn issue_facts(row: &IssueRow, offset: OffsetFn) -> Vec<String> {
    let issue = &row.issue;
    let list = |values: &[String]| {
        values
            .iter()
            .map(|value| plain(value, NAME_CAP))
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut facts = vec![format!(
        "{} at level {}, first {}, last {}.",
        events_text(issue.count),
        level_word(issue.level).to_lowercase(),
        moment_text(issue.first_seen_ms, offset),
        moment_text(issue.last_seen_ms, offset)
    )];
    let releases = list(&issue.releases);
    if !releases.is_empty() {
        facts.push(format!("Seen in release {releases}."));
    }
    let environments = list(&issue.environments);
    if !environments.is_empty() {
        facts.push(format!("Seen in environment {environments}."));
    }
    facts
}

/// One stored event of the open issue.
pub(super) fn event_row(event: &EventSummary, current: bool, offset: OffsetFn) -> ErrEvent {
    let mut parts = vec![
        moment_text(event.received_ms, offset),
        level_word(event.level).to_string(),
    ];
    if let Some(release) = &event.release {
        parts.push(format!("release {}", plain(release, NAME_CAP)));
    }
    if let Some(environment) = &event.environment {
        parts.push(plain(environment, NAME_CAP));
    }
    parts.push(bytes(event.size));
    if event.first {
        parts.push("the first event".to_string());
    }
    ErrEvent {
        id: event.id.to_string().into(),
        text: parts.join("  ·  ").into(),
        current,
    }
}

/// "Received Dec 12 14:05:09  ·  javascript  ·  server web-1"
pub(super) fn event_head(view: &EventView, offset: OffsetFn) -> String {
    let event = &view.event;
    let mut parts = vec![format!(
        "Received {}",
        moment_text(view.received_ms, offset)
    )];
    let mut add = |label: &str, value: &str| {
        let value = plain(value, NAME_CAP);
        if !value.is_empty() {
            parts.push(format!("{label}{value}"));
        }
    };
    add("", &event.platform);
    add("server ", event.server_name.as_deref().unwrap_or(""));
    add("release ", event.release.as_deref().unwrap_or(""));
    add("environment ", event.environment.as_deref().unwrap_or(""));
    add("transaction ", event.transaction.as_deref().unwrap_or(""));
    if let Some(sdk) = &event.sdk {
        let version = sdk.version.as_deref().unwrap_or("");
        add("sent by ", format!("{} {version}", sdk.name).trim());
    }
    parts.join("  ·  ")
}

/// The message of an event; empty when it has none.
pub(super) fn event_message(event: &Event) -> String {
    event
        .message
        .as_ref()
        .map(|message| plain(&message.formatted, 2 * SENTENCE_CAP))
        .unwrap_or_default()
}

fn position(file: &str, line: Option<u32>, column: Option<u32>) -> String {
    match (line, column) {
        (Some(line), Some(column)) if column > 0 => format!("{file}:{line}:{column}"),
        (Some(line), _) => format!("{file}:{line}"),
        (None, _) => file.to_string(),
    }
}

/// One frame of a stack trace. With a source map the place is the original file, line and
/// function, and the minified place is said under it; without one the frame is shown as the
/// application sent it.
pub(super) fn frame_row(frame: &Frame) -> ErrFrame {
    let sent_file = frame
        .filename
        .as_deref()
        .or(frame.module.as_deref())
        .or(frame.abs_path.as_deref())
        .unwrap_or("an unknown file");
    let sent = position(&plain(sent_file, SENTENCE_CAP), frame.lineno, frame.colno);
    let named = |function: Option<&str>, place: &str| match function {
        Some(function) if !function.trim().is_empty() => {
            format!("{} in {place}", plain(function, NAME_CAP))
        }
        _ => place.to_string(),
    };
    let code = |line: Option<&str>| line.map(|line| plain(line, CODE_CAP)).unwrap_or_default();
    match frame.original.as_deref() {
        Some(original) => {
            let file = original.source.as_deref().unwrap_or("an unknown source");
            let place = position(
                &plain(file, SENTENCE_CAP),
                Some(original.lineno),
                Some(original.colno),
            );
            ErrFrame {
                place: named(
                    original.name.as_deref().or(frame.function.as_deref()),
                    &place,
                )
                .into(),
                raw: format!("Minified: {sent}").into(),
                code: code(original.context_line.as_deref()).into(),
                own: original.in_app,
            }
        }
        None => ErrFrame {
            place: named(frame.function.as_deref(), &sent).into(),
            raw: "".into(),
            code: code(frame.context_line.as_deref()).into(),
            own: frame.in_app == Some(true),
        },
    }
}

/// The frames of a trace as they are shown: the most recent call first (an SDK sends it
/// last), at most [`MAX_FRAMES`].
pub(super) fn frame_rows(frames: &[Frame]) -> Vec<ErrFrame> {
    frames
        .iter()
        .rev()
        .take(MAX_FRAMES)
        .map(frame_row)
        .collect()
}

/// One exception of an event with its trace.
pub(super) fn exception_row(exception: &Exception) -> (String, String, Vec<ErrFrame>) {
    let ty = exception.ty.as_deref().map(|ty| plain(ty, NAME_CAP));
    let value = exception
        .value
        .as_deref()
        .map(|value| plain(value, 2 * SENTENCE_CAP));
    let title = match (ty, value) {
        (Some(ty), Some(value)) if !value.is_empty() => format!("{ty}: {value}"),
        (Some(ty), _) => ty,
        (None, Some(value)) => value,
        (None, None) => "An exception without a type".to_string(),
    };
    let mut detail = Vec::new();
    if let Some(mechanism) = &exception.mechanism {
        match mechanism.handled {
            Some(true) => detail.push("Handled".to_string()),
            Some(false) => detail.push("Unhandled".to_string()),
            None => {}
        }
        if let Some(ty) = &mechanism.ty {
            detail.push(format!("caught by {}", plain(ty, NAME_CAP)));
        }
    }
    if let Some(module) = &exception.module {
        detail.push(format!("module {}", plain(module, NAME_CAP)));
    }
    (title, detail.join("  ·  "), frame_rows(&exception.frames))
}

/// The exceptions of an event: the one that was thrown last first, as an SDK sends the
/// cause before it.
pub(super) fn exception_views(event: &Event) -> Vec<ErrException> {
    event
        .exceptions
        .iter()
        .rev()
        .map(|exception| {
            let (title, detail, frames) = exception_row(exception);
            ErrException {
                title: title.into(),
                detail: detail.into(),
                frames: slint::ModelRc::new(slint::VecModel::from(frames)),
            }
        })
        .collect()
}

fn pair(key: &str, value: &str) -> ErrPair {
    ErrPair {
        key: plain(key, NAME_CAP).into(),
        value: plain(value, CODE_CAP).into(),
    }
}

/// One breadcrumb: when and what kind as the key, what it says as the value.
fn crumb_row(crumb: &Breadcrumb, offset: OffsetFn) -> ErrPair {
    let mut key = Vec::new();
    if let Some(at) = crumb.timestamp_ms {
        key.push(moment_text(at, offset));
    }
    if let Some(category) = crumb.category.as_deref().or(crumb.ty.as_deref()) {
        key.push(category.to_string());
    }
    if let Some(level) = crumb.level {
        key.push(level_word(level).to_lowercase());
    }
    let mut value = crumb.message.clone().unwrap_or_default();
    if let Some(data) = &crumb.data {
        if !value.is_empty() {
            value.push_str("  ");
        }
        value.push_str(&data.to_string());
    }
    pair(&key.join("  "), &value)
}

/// The last breadcrumbs before the error, newest first.
pub(super) fn crumb_rows(event: &Event, offset: OffsetFn) -> Vec<ErrPair> {
    event
        .breadcrumbs
        .iter()
        .rev()
        .take(MAX_CRUMBS)
        .map(|crumb| crumb_row(crumb, offset))
        .collect()
}

/// The tags of an event, and who it happened to when the application said so.
pub(super) fn tag_rows(event: &Event) -> Vec<ErrPair> {
    let mut rows: Vec<ErrPair> = event
        .tags
        .iter()
        .take(MAX_PAIRS)
        .map(|(key, value)| pair(key, value))
        .collect();
    if let Some(user) = &event.user {
        let fields = [
            ("user id", &user.id),
            ("user name", &user.username),
            ("user email", &user.email),
            ("user address", &user.ip_address),
        ];
        for (key, value) in fields {
            if let Some(value) = value {
                rows.push(pair(key, value));
            }
        }
    }
    rows
}

/// The request an event happened in. Its URL is text like everything else.
pub(super) fn request_rows(request: Option<&RequestInfo>) -> Vec<ErrPair> {
    let Some(request) = request else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    if let Some(method) = &request.method {
        rows.push(pair("method", method));
    }
    if let Some(url) = &request.url {
        rows.push(pair("url", url));
    }
    if let Some(query) = request.query_string.as_deref().filter(|q| !q.is_empty()) {
        rows.push(pair("query", query));
    }
    rows.extend(
        request
            .headers
            .iter()
            .take(MAX_PAIRS)
            .map(|(key, value)| pair(key, value)),
    );
    rows
}

/// What the hub or this app left out of an event, so that what is shown is not taken for
/// the whole.
pub(super) fn event_notes(view: &EventView) -> Vec<String> {
    let event = &view.event;
    let mut notes = Vec::new();
    if !view.trimmed.is_empty() {
        let parts: Vec<String> = view
            .trimmed
            .iter()
            .map(|part| plain(part, NAME_CAP))
            .collect();
        notes.push(format!(
            "The hub cut this event to fit its size cap: {}.",
            parts.join(", ")
        ));
    }
    if view.cut {
        notes.push("Long texts of this event are cut for showing.".to_string());
    }
    let longest = event
        .exceptions
        .iter()
        .map(|exception| exception.frames.len())
        .chain([event.stacktrace.len()])
        .max()
        .unwrap_or(0);
    if longest > MAX_FRAMES {
        notes.push(format!(
            "A stack trace has {longest} frames; the {MAX_FRAMES} most recent are shown."
        ));
    }
    if event.breadcrumbs.len() > MAX_CRUMBS {
        notes.push(format!(
            "The event has {}; the {MAX_CRUMBS} newest are shown.",
            count(event.breadcrumbs.len(), "breadcrumb", "breadcrumbs")
        ));
    }
    notes
}

/// A project in the choice: "checkout (Shop)".
pub(super) fn project_label(project: &ProjectView, app: Option<&str>) -> String {
    let name = plain(&project.name, NAME_CAP);
    match app {
        Some(app) => format!("{name} ({})", plain(app, NAME_CAP)),
        None => format!("{name} (no app)"),
    }
}

#[cfg(test)]
mod tests;
