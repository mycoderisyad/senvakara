//! The read answers of `hub_errors`: the issue list, one issue, one
//! event, and the `errors.*` signals.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use senvakara_monitor_core::protocol::{
    to_payload, End, EndStatus, ErrorCode, ErrorReply, EventFull, Frame, HubSignal, IssueDetail,
    IssueQuery, IssueRow, IssueSort, IssuesChunk, IssuesQuery, Kind, SignalList,
    MAX_EVENTS_PER_ISSUE, MAX_FRAME_LEN, MAX_ISSUES_PER_LIST, MAX_ISSUE_OFFSET, MAX_ISSUE_TEXT,
    MIN_FRAME_LEN,
};
use senvakara_monitor_core::rules::Value;

use super::not_found;
use crate::hub::store::IssueFilter;
use crate::hub::uptime::store_failed;
use crate::hub::Hub;

/// Issues read per page of `hub.issues.list` (about 1 KiB each, up to
/// about 20 KiB); a page too large for one CHUNK is split.
const ISSUES_PER_CHUNK: u32 = 200;
/// The window of `errors.events_5m`.
const FIVE_MINUTES_MS: i64 = 5 * 60_000;

impl Hub {
    /// One issue with its newest events (`hub.issues.get`).
    pub(crate) fn issue_detail(&self, query: &IssueQuery) -> Result<IssueDetail, ErrorReply> {
        let store = self.store.lock().unwrap();
        let issue = store
            .issue(query.issue_id)
            .map_err(store_failed)?
            .ok_or_else(|| not_found("issue"))?;
        let events = store
            .event_summaries(query.issue_id, query.events.min(MAX_EVENTS_PER_ISSUE))
            .map_err(store_failed)?;
        Ok(IssueDetail { issue, events })
    }

    /// One stored event in full (`hub.events.get`).
    pub(crate) fn event_full(&self, id: i64) -> Result<EventFull, ErrorReply> {
        self.store
            .lock()
            .unwrap()
            .event_full(id)
            .map_err(store_failed)?
            .ok_or_else(|| not_found("event"))
    }

    /// `errors.events_5m`, `errors.newest_issue` and
    /// `errors.newest_regression` of every project.
    pub(crate) fn error_signals(&self, into: &mut SignalList) -> Result<(), ErrorReply> {
        let since = self.now_ms() - FIVE_MINUTES_MS;
        let projects = self
            .store
            .lock()
            .unwrap()
            .error_signals(since)
            .map_err(store_failed)?;
        for project in projects {
            let subject = project.project_id.to_string();
            let mut push = |signal: &str, value: Value| {
                into.signals.push(HubSignal {
                    subject: subject.clone(),
                    signal: signal.to_owned(),
                    value,
                });
            };
            push("errors.events_5m", Value::Number(project.events as f64));
            if let Some(id) = project.newest_issue {
                push("errors.newest_issue", Value::Text(id.to_string()));
            }
            if let Some(regression) = project.newest_regression {
                push("errors.newest_regression", Value::Text(regression));
            }
        }
        Ok(())
    }
}

/// Streams the issues of a project (`hub.issues.list`) as CHUNKs and
/// returns the END. The query's `offset` skips that many matching issues
/// before the first one sent, and its `text` keeps the issues whose title
/// or culprit contains it, ASCII letters compared case-insensitively.
pub(crate) fn stream_issues(
    hub: &Hub,
    id: u32,
    query: &IssuesQuery,
    cancel: &AtomicBool,
    send: &mut dyn FnMut(&Frame) -> io::Result<()>,
) -> io::Result<Frame> {
    match hub.store.lock().unwrap().project(query.project_id) {
        Ok(Some(_)) => {}
        Ok(None) => return Ok(not_found("project").to_frame(id)),
        Err(error) => return Ok(store_failed(error).to_frame(id)),
    }
    let mut left = query.limit.min(MAX_ISSUES_PER_LIST);
    if left == 0 {
        let reply = ErrorReply::new(ErrorCode::BadParams, "limit must be at least 1");
        return Ok(reply.to_frame(id));
    }
    if query.offset > MAX_ISSUE_OFFSET {
        let message = format!("offset must be at most {MAX_ISSUE_OFFSET}");
        return Ok(ErrorReply::new(ErrorCode::BadParams, message).to_frame(id));
    }
    let text = query.text.as_deref().map(str::trim).unwrap_or_default();
    if text.len() > MAX_ISSUE_TEXT {
        let message = format!("text must be at most {MAX_ISSUE_TEXT} bytes");
        return Ok(ErrorReply::new(ErrorCode::BadParams, message).to_frame(id));
    }
    let text = text.to_ascii_lowercase();
    let filter = IssueFilter {
        state: query.state,
        sort: query.sort,
        text: (!text.is_empty()).then_some(text.as_str()),
    };
    let mut offset = query.offset;
    let mut after = None;
    while left > 0 {
        if cancel.load(Ordering::SeqCst) {
            return Ok(End::new(EndStatus::Cancelled, "cancelled").to_frame(id));
        }
        let wanted = left.min(ISSUES_PER_CHUNK);
        let page =
            hub.store
                .lock()
                .unwrap()
                .issues_page(query.project_id, &filter, after, offset, wanted);
        // Later pages go on from the last issue sent.
        offset = 0;
        let issues = match page {
            Ok(issues) => issues,
            Err(error) => {
                let end = End::new(EndStatus::Failed, format!("the hub store failed: {error}"));
                return Ok(end.to_frame(id));
            }
        };
        let full = issues.len() == wanted as usize;
        after = issues.last().map(|row| {
            let key = match query.sort {
                IssueSort::LastSeen => row.issue.last_seen_ms,
                IssueSort::Count => i64::try_from(row.issue.count).unwrap_or(i64::MAX),
            };
            (key, row.id)
        });
        left -= issues.len() as u32;
        if let Some(end) = send_fitting(id, issues, query.offset, send)? {
            return Ok(end.to_frame(id));
        }
        if !full {
            break;
        }
    }
    Ok(End::new(EndStatus::Complete, "").to_frame(id))
}

/// Sends `issues` as CHUNKs that each fit in a frame: a page whose JSON is
/// too large (fifty long releases and environments make an issue about
/// 20 KiB) is halved until its parts fit, in order. Returns the END to stop
/// with when an issue cannot be written or does not fit alone.
fn send_fitting(
    id: u32,
    issues: Vec<IssueRow>,
    offset: u32,
    send: &mut dyn FnMut(&Frame) -> io::Result<()>,
) -> io::Result<Option<End>> {
    let mut pending = vec![issues];
    while let Some(issues) = pending.pop() {
        if issues.is_empty() {
            continue;
        }
        let chunk = IssuesChunk {
            issues,
            offset: Some(offset),
        };
        let payload = match to_payload(&chunk) {
            Ok(payload) => payload,
            Err(error) => return Ok(Some(End::new(EndStatus::Failed, error.to_string()))),
        };
        if payload.len() + MIN_FRAME_LEN as usize <= MAX_FRAME_LEN as usize {
            send(&Frame::new(Kind::Chunk, id, payload))?;
            continue;
        }
        let mut front = chunk.issues;
        if front.len() == 1 {
            let reason = format!("issue {} is too large for one frame", front[0].id);
            return Ok(Some(End::new(EndStatus::Failed, reason)));
        }
        let back = front.split_off(front.len() / 2);
        pending.push(back);
        pending.push(front);
    }
    Ok(None)
}
