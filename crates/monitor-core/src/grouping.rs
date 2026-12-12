//! Grouping of error events into issues and the issue states (MON-IMPL-48).
//!
//! The documented order (MONITORING.md §7, ADR-047): a fingerprint the
//! application set, where `{{ default }}` stands for our own grouping; else
//! the application's frames of the stack traces (with the exception types);
//! else the exception types and values; else the message. Sentry's
//! server-side grouping rules are not reproduced: no fingerprint rules, no
//! stack-trace rules, and no variables but `{{ default }}`: any other
//! `{{ ... }}` entry is taken literally.
//!
//! Application frames are those with `in_app: true`. When no frame of a
//! trace says either way (the Java SDK sends no `in_app`), every frame is
//! used; when frames say `false` and none `true`, the trace is not used.
//!
//! The hash is the first 16 bytes of a SHA-256, as 32 hex digits, over a
//! version tag and the length-prefixed parts, so no two different lists of
//! parts can give the same input. Group on the scrubbed event, so that what
//! is stored explains the grouping.

mod issue;
mod normalize;

pub use issue::{on_action, on_event, Action, Issue, IssueState, Notice, MAX_RELEASES};

use sha2::{Digest, Sha256};

use crate::envelope::{Event, Frame};

/// Changes when the rules change, so that old and new hashes never meet.
const VERSION: &str = "senvakara-grouping-1";
/// Bytes of a title and of a culprit.
const MAX_TITLE: usize = 256;

/// What the hash was built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// The application's fingerprint.
    Fingerprint,
    /// Application frames of the stack traces.
    Frames,
    /// Exception types and values.
    Exception,
    /// The message.
    Message,
    /// Nothing usable: one issue per platform.
    Nothing,
}

/// The grouping of one event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grouping {
    /// 32 lowercase hex digits; equal for events of one issue.
    pub hash: String,
    /// What the hash was built from.
    pub basis: Basis,
    /// `Type: value` of the raised exception, or the message.
    pub title: String,
    /// Where it happened: `function (module or file)` of the newest
    /// application frame, else the transaction.
    pub culprit: String,
}

/// Groups one event.
pub fn group(event: &Event) -> Grouping {
    let (default_basis, default_parts) = default_parts(event);
    let (basis, parts) = if event.fingerprint.is_empty() {
        (default_basis, default_parts)
    } else {
        let mut parts = Vec::new();
        for entry in &event.fingerprint {
            if is_default(entry) {
                parts.extend(default_parts.iter().cloned());
            } else {
                parts.push(format!("fingerprint:{entry}"));
            }
        }
        (Basis::Fingerprint, parts)
    };
    Grouping {
        hash: hash(&parts),
        basis,
        title: title(event),
        culprit: culprit(event),
    }
}

/// `{{ default }}`, with any spacing and case.
fn is_default(entry: &str) -> bool {
    let inner: String = entry.chars().filter(|c| !c.is_whitespace()).collect();
    inner.eq_ignore_ascii_case("{{default}}")
}

fn default_parts(event: &Event) -> (Basis, Vec<String>) {
    let mut parts = Vec::new();
    let traces: Vec<(Option<&str>, &[Frame])> = if event.exceptions.is_empty() {
        vec![(None, event.stacktrace.as_slice())]
    } else {
        event
            .exceptions
            .iter()
            .map(|e| (e.ty.as_deref(), e.frames.as_slice()))
            .collect()
    };
    let mut any_frames = false;
    for (ty, frames) in &traces {
        if let Some(ty) = ty {
            parts.push(format!("type:{ty}"));
        }
        for frame in app_frames(frames) {
            if let Some(part) = normalize::frame(frame) {
                parts.push(format!("frame:{part}"));
                any_frames = true;
            }
        }
    }
    if any_frames {
        return (Basis::Frames, parts);
    }
    let exception_parts: Vec<String> = event
        .exceptions
        .iter()
        .flat_map(|e| {
            let ty = e.ty.as_deref().map(|ty| format!("type:{ty}"));
            let value = e
                .value
                .as_deref()
                .map(|value| format!("value:{}", normalize::first_line(value)));
            ty.into_iter().chain(value)
        })
        .collect();
    if !exception_parts.is_empty() {
        return (Basis::Exception, exception_parts);
    }
    if let Some(message) = &event.message {
        let text = message.template.as_deref().unwrap_or(&message.formatted);
        return (
            Basis::Message,
            vec![format!("message:{}", normalize::first_line(text))],
        );
    }
    (Basis::Nothing, vec![format!("platform:{}", event.platform)])
}

/// The frames that stand for the application in one trace.
fn app_frames(frames: &[Frame]) -> Vec<&Frame> {
    let marked: Vec<&Frame> = frames.iter().filter(|f| f.in_app == Some(true)).collect();
    if !marked.is_empty() {
        marked
    } else if frames.iter().all(|f| f.in_app.is_none()) {
        frames.iter().collect()
    } else {
        Vec::new()
    }
}

fn hash(parts: &[String]) -> String {
    let mut hasher = Sha256::new();
    for part in std::iter::once(VERSION).chain(parts.iter().map(String::as_str)) {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn title(event: &Event) -> String {
    let raised = event.exceptions.last();
    let ty = raised.and_then(|e| e.ty.as_deref());
    let value = raised
        .and_then(|e| e.value.as_deref())
        .map(|v| v.lines().next().unwrap_or_default());
    let text = match (ty, value) {
        (Some(ty), Some(value)) => format!("{ty}: {value}"),
        (Some(text), None) | (None, Some(text)) => text.to_owned(),
        (None, None) => match &event.message {
            Some(message) => message
                .formatted
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned(),
            None => "<unlabeled event>".to_owned(),
        },
    };
    cut(&text)
}

fn culprit(event: &Event) -> String {
    let frames = match event.exceptions.last() {
        Some(raised) => raised.frames.as_slice(),
        None => event.stacktrace.as_slice(),
    };
    let newest = app_frames(frames).last().copied().or_else(|| frames.last());
    let from_frame = newest.and_then(|frame| {
        let function = frame.function.as_deref().map(normalize::function);
        let place = frame.module.clone().or_else(|| normalize::file(frame));
        match (function, place) {
            (Some(function), Some(place)) => Some(format!("{function} ({place})")),
            (Some(only), None) | (None, Some(only)) => Some(only),
            (None, None) => None,
        }
    });
    cut(&from_frame
        .or_else(|| event.transaction.clone())
        .unwrap_or_default())
}

fn cut(text: &str) -> String {
    let mut end = MAX_TITLE.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default().to_owned()
}
