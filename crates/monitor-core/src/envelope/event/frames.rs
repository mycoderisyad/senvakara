//! Exceptions and stack frames of an event.

use serde_json::{Map, Value};

use super::json::{cap, text, tree};
use super::{Exception, Frame, Mechanism};

/// Exceptions kept per event: the last ones of the chain, which include the
/// one raised.
pub(super) const MAX_EXCEPTIONS: usize = 10;
/// Frames kept per stack trace: the newest, nearest the error.
pub(super) const MAX_FRAMES: usize = 250;
/// Lines of `pre_context` and of `post_context` kept per frame.
pub(super) const MAX_CONTEXT_LINES: usize = 5;
/// Bytes of an exception type and of a mechanism type.
pub(super) const MAX_TYPE: usize = 256;
/// Bytes of an exception value.
pub(super) const MAX_VALUE: usize = 4096;
/// Bytes of a frame's file name, path, module or function.
pub(super) const MAX_LOCATION: usize = 1024;
/// Bytes of one source line of a frame.
pub(super) const MAX_SOURCE_LINE: usize = 1024;

/// The exceptions of `exception`: an object with `values` (most SDKs) or a
/// bare array (Go). Entries that are not objects are skipped.
pub(super) fn exceptions(value: Option<&Value>) -> Vec<Exception> {
    let list = match value {
        Some(Value::Array(list)) => list,
        Some(Value::Object(map)) => match map.get("values") {
            Some(Value::Array(list)) => list,
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    newest(list, MAX_EXCEPTIONS)
        .iter()
        .filter_map(Value::as_object)
        .map(exception)
        .collect()
}

fn exception(map: &Map<String, Value>) -> Exception {
    Exception {
        ty: text(map, "type", MAX_TYPE),
        value: text(map, "value", MAX_VALUE),
        module: text(map, "module", MAX_LOCATION),
        mechanism: map
            .get("mechanism")
            .and_then(Value::as_object)
            .map(|m| Mechanism {
                ty: text(m, "type", MAX_TYPE),
                handled: m.get("handled").and_then(Value::as_bool),
            }),
        frames: stacktrace(map.get("stacktrace")),
    }
}

/// The frames of a `stacktrace` object, oldest first as the SDKs send them.
pub(super) fn stacktrace(value: Option<&Value>) -> Vec<Frame> {
    match value.and_then(|v| v.get("frames")) {
        Some(Value::Array(list)) => newest(list, MAX_FRAMES)
            .iter()
            .filter_map(Value::as_object)
            .map(frame)
            .collect(),
        _ => Vec::new(),
    }
}

fn frame(map: &Map<String, Value>) -> Frame {
    let number = |key: &str| {
        map.get(key)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    let lines = |key: &str, keep_last: bool| -> Vec<String> {
        let Some(Value::Array(list)) = map.get(key) else {
            return Vec::new();
        };
        let picked = if keep_last {
            newest(list, MAX_CONTEXT_LINES)
        } else {
            list.get(..MAX_CONTEXT_LINES.min(list.len()))
                .unwrap_or_default()
        };
        picked
            .iter()
            .filter_map(Value::as_str)
            .map(|line| cap(line, MAX_SOURCE_LINE))
            .collect()
    };
    Frame {
        filename: text(map, "filename", MAX_LOCATION),
        abs_path: text(map, "abs_path", MAX_LOCATION),
        module: text(map, "module", MAX_LOCATION),
        function: text(map, "function", MAX_LOCATION),
        lineno: number("lineno"),
        colno: number("colno"),
        in_app: map.get("in_app").and_then(Value::as_bool),
        context_line: text(map, "context_line", MAX_SOURCE_LINE),
        pre_context: lines("pre_context", true),
        post_context: lines("post_context", false),
        vars: map.get("vars").map(tree),
        original: None,
    }
}

/// The last `count` entries of `list`.
pub(super) fn newest(list: &[Value], count: usize) -> &[Value] {
    list.get(list.len().saturating_sub(count)..)
        .unwrap_or_default()
}
