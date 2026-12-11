//! One typed error event from the differing shapes the SDKs send.
//!
//! Seen in MON-SPIKE-06: `exception` as `{"values": [...]}` or as a bare
//! array (Go); `event_id` in the body or only in the envelope header (PHP);
//! timestamps as float seconds (JavaScript, PHP) or RFC 3339 with `Z` (Java)
//! or a local offset (Go); `in_app` present or absent (Java); request headers
//! as strings or lists of strings (PHP); tags with non-string values. Fields
//! of the wrong type are treated as absent rather than refusing the event.
//!
//! Every string is cut to a stated byte length and every collection to a
//! stated count (constants in `json`, `frames` and `parts`), so what is
//! stored is bounded whatever was sent.

mod frames;
mod json;
mod parts;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::parse::event_id;
use crate::sourcemap::{DebugImages, Original};

/// Bytes of each fingerprint entry, and entries kept.
const MAX_FINGERPRINT_PART: usize = 256;
const MAX_FINGERPRINT: usize = 32;
/// The platform when none or an empty one is sent.
const DEFAULT_PLATFORM: &str = "other";

/// Severity of an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// The process or request died.
    Fatal,
    /// An error; the default when the SDK sends no level.
    Error,
    /// A warning.
    Warning,
    /// Information, for example a captured message.
    Info,
    /// Debug output.
    Debug,
}

/// An error or message event, normalised and capped.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// 32 lowercase hex digits: the body's id, else the envelope header's,
    /// else derived from the SHA-256 of the payload.
    pub event_id: String,
    /// When it happened, Unix milliseconds, if the SDK said.
    pub timestamp_ms: Option<i64>,
    /// Severity; error when not sent.
    pub level: Level,
    /// SDK platform such as `javascript`, `node`, `php`, `go`, `java`.
    pub platform: String,
    /// Logger name.
    pub logger: Option<String>,
    /// Route or transaction name.
    pub transaction: Option<String>,
    /// Host name the SDK reported.
    pub server_name: Option<String>,
    /// Application release.
    pub release: Option<String>,
    /// Build variant of the release.
    pub dist: Option<String>,
    /// Deployment environment.
    pub environment: Option<String>,
    /// Message of a captured message, or of a log entry.
    pub message: Option<Message>,
    /// The exception chain as sent: the last one is the one raised.
    pub exceptions: Vec<Exception>,
    /// The event's own stack trace, when it has no exception.
    pub stacktrace: Vec<Frame>,
    /// What happened before, oldest first.
    pub breadcrumbs: Vec<Breadcrumb>,
    /// The HTTP request being handled.
    pub request: Option<RequestInfo>,
    /// The user the application named.
    pub user: Option<User>,
    /// Tags as name and value text.
    pub tags: Vec<(String, String)>,
    /// Context objects (os, runtime, device, trace and the like).
    pub contexts: Map<String, Value>,
    /// Extra data the application attached.
    pub extra: Map<String, Value>,
    /// The application's fingerprint; empty when it set none.
    pub fingerprint: Vec<String>,
    /// The SDK that sent it.
    pub sdk: Option<Sdk>,
    /// The `sourcemap` images of `debug_meta`: the debug id of each
    /// minified file in the frames (MON-IMPL-50). Events stored before
    /// source maps read back with none.
    #[serde(default)]
    pub debug_images: DebugImages,
}

/// A message, as shown and as its template before parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// The text to show.
    pub formatted: String,
    /// The template with placeholders, when it differs from `formatted`.
    pub template: Option<String>,
}

/// One exception of the chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Exception {
    /// Class or type name.
    #[serde(rename = "type")]
    pub ty: Option<String>,
    /// Message of the exception.
    pub value: Option<String>,
    /// Module or package of the type.
    pub module: Option<String>,
    /// How it was caught.
    pub mechanism: Option<Mechanism>,
    /// Stack frames, oldest first: the last frame raised it.
    pub frames: Vec<Frame>,
}

/// How an exception was caught.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mechanism {
    /// For example `onerror` or `UncaughtExceptionHandler`.
    #[serde(rename = "type")]
    pub ty: Option<String>,
    /// False when nothing in the application caught it.
    pub handled: Option<bool>,
}

/// One stack frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    /// File name relative to the project, as the SDK gives it.
    pub filename: Option<String>,
    /// Absolute path of the file.
    pub abs_path: Option<String>,
    /// Module, package or namespace.
    pub module: Option<String>,
    /// Function name.
    pub function: Option<String>,
    /// Line number, from 1.
    pub lineno: Option<u32>,
    /// Column number, from 1.
    pub colno: Option<u32>,
    /// Whether the frame is the application's own code; `None` if unsaid.
    pub in_app: Option<bool>,
    /// The source line.
    pub context_line: Option<String>,
    /// Source lines before, the nearest last.
    pub pre_context: Vec<String>,
    /// Source lines after.
    pub post_context: Vec<String>,
    /// Local variables, capped like other free-form trees.
    pub vars: Option<Value>,
    /// Where a minified frame came from, found through a source map by
    /// the hub; the fields above stay as the SDK sent them. Never set by
    /// [`normalize_event`], whatever the payload holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<Box<Original>>,
}

/// One breadcrumb.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Breadcrumb {
    /// When, Unix milliseconds.
    pub timestamp_ms: Option<i64>,
    /// Breadcrumb type such as `http` or `navigation`.
    #[serde(rename = "type")]
    pub ty: Option<String>,
    /// Category such as `fetch` or `console`.
    pub category: Option<String>,
    /// Severity.
    pub level: Option<Level>,
    /// Text.
    pub message: Option<String>,
    /// Structured data.
    pub data: Option<Value>,
}

/// The HTTP request interface, without cookies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestInfo {
    /// HTTP method.
    pub method: Option<String>,
    /// Request URL.
    pub url: Option<String>,
    /// Query string as text.
    pub query_string: Option<String>,
    /// Header names and values.
    pub headers: Vec<(String, String)>,
    /// Server environment names and values.
    pub env: Vec<(String, String)>,
    /// Request body as the SDK captured it.
    pub data: Option<Value>,
}

/// The user interface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct User {
    /// Application user id.
    pub id: Option<String>,
    /// User name.
    pub username: Option<String>,
    /// E-mail address.
    pub email: Option<String>,
    /// Client address; removed by scrubbing before anything is stored.
    pub ip_address: Option<String>,
    /// Other data the application attached.
    pub data: Option<Value>,
}

/// The SDK that sent an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sdk {
    /// For example `sentry.javascript.nextjs`.
    pub name: String,
    /// SDK version.
    pub version: Option<String>,
}

/// Why an event payload was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EventError {
    /// The payload is not valid UTF-8 JSON, is nested deeper than the JSON
    /// reader allows (128), or is not an object.
    #[error("the event payload is not a JSON object")]
    NotAnObject,
}

/// Normalises an `event` item payload. `header_event_id` is the envelope
/// header's `event_id`, used when the body has none.
///
/// Fails with [`EventError::NotAnObject`] when the payload is not a JSON
/// object; every other oddity is tolerated.
pub fn normalize_event(payload: &[u8], header_event_id: Option<&str>) -> Result<Event, EventError> {
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(payload) else {
        return Err(EventError::NotAnObject);
    };
    let short = |key: &str| json::text(&map, key, parts::MAX_SHORT);
    let id = map
        .get("event_id")
        .and_then(Value::as_str)
        .and_then(event_id)
        .or_else(|| header_event_id.and_then(event_id))
        .unwrap_or_else(|| derived_id(payload));
    Ok(Event {
        event_id: id,
        timestamp_ms: json::timestamp(map.get("timestamp")),
        level: parts::level(map.get("level")).unwrap_or(Level::Error),
        platform: short("platform").unwrap_or_else(|| DEFAULT_PLATFORM.to_owned()),
        logger: short("logger"),
        transaction: short("transaction"),
        server_name: short("server_name"),
        release: short("release"),
        dist: short("dist"),
        environment: short("environment"),
        message: parts::message(&map),
        exceptions: frames::exceptions(map.get("exception")),
        stacktrace: frames::stacktrace(map.get("stacktrace")),
        breadcrumbs: parts::breadcrumbs(map.get("breadcrumbs")),
        request: parts::request(map.get("request")),
        user: parts::user(map.get("user")),
        tags: parts::tags(map.get("tags")),
        contexts: json::tree_map(map.get("contexts")),
        extra: json::tree_map(map.get("extra")),
        fingerprint: fingerprint(map.get("fingerprint")),
        sdk: parts::sdk(map.get("sdk")),
        debug_images: DebugImages::from_debug_meta(map.get("debug_meta")),
    })
}

fn fingerprint(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(list)) = value else {
        return Vec::new();
    };
    list.iter()
        .take(MAX_FINGERPRINT)
        .filter_map(|part| json::scalar(part, MAX_FINGERPRINT_PART))
        .collect()
}

/// An id for an event that came without one: the first 16 bytes of the
/// payload's SHA-256, so the same payload always gets the same id.
fn derived_id(payload: &[u8]) -> String {
    Sha256::digest(payload)
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests;
