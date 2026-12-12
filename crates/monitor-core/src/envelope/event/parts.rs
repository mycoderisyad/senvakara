//! Message, request, user, breadcrumbs, tags and SDK of an event.

use serde_json::{Map, Value};

use super::frames::newest;
use super::json::{cap, scalar, text, timestamp, tree};
use super::{Breadcrumb, Level, Message, RequestInfo, Sdk, User};

/// Bytes of a message, formatted or template.
pub(super) const MAX_MESSAGE: usize = 8192;
/// Bytes of short fields: level, platform, release, environment, logger,
/// transaction, server name, dist, SDK name and version, HTTP method, tag
/// values, breadcrumb type and category.
pub(super) const MAX_SHORT: usize = 200;
/// Bytes of a tag key and of a header or `env` name.
pub(super) const MAX_NAME: usize = 128;
/// Bytes of a URL, query string, header value or `env` value.
pub(super) const MAX_URL: usize = 2048;
/// Headers kept per request, and `env` entries.
pub(super) const MAX_HEADERS: usize = 64;
/// Tags kept per event.
pub(super) const MAX_TAGS: usize = 100;
/// Breadcrumbs kept per event: the newest.
pub(super) const MAX_BREADCRUMBS: usize = 100;
/// Bytes of a breadcrumb message.
pub(super) const MAX_CRUMB_MESSAGE: usize = 1024;

/// `logentry` first, then `message` as a string or the same object form.
pub(super) fn message(event: &Map<String, Value>) -> Option<Message> {
    let from_object = |map: &Map<String, Value>| {
        let template = text(map, "message", MAX_MESSAGE);
        let formatted = text(map, "formatted", MAX_MESSAGE);
        match (formatted, template) {
            (Some(formatted), template) => Some(Message {
                template: template.filter(|t| *t != formatted),
                formatted,
            }),
            (None, Some(template)) => Some(Message {
                formatted: template,
                template: None,
            }),
            (None, None) => None,
        }
    };
    let logentry = event
        .get("logentry")
        .and_then(Value::as_object)
        .and_then(from_object);
    logentry.or_else(|| match event.get("message") {
        Some(Value::String(s)) if !s.is_empty() => Some(Message {
            formatted: cap(s, MAX_MESSAGE),
            template: None,
        }),
        Some(Value::Object(map)) => from_object(map),
        _ => None,
    })
}

/// `level`, defaulting to error; `warn` is read as warning.
pub(super) fn level(value: Option<&Value>) -> Option<Level> {
    match value?.as_str()?.to_ascii_lowercase().as_str() {
        "fatal" | "critical" => Some(Level::Fatal),
        "error" => Some(Level::Error),
        "warning" | "warn" => Some(Level::Warning),
        "info" | "log" => Some(Level::Info),
        "debug" => Some(Level::Debug),
        _ => None,
    }
}

/// The request interface. `cookies` is never read: cookies are private data
/// and are not kept (MONITORING.md §7).
pub(super) fn request(value: Option<&Value>) -> Option<RequestInfo> {
    let map = value?.as_object()?;
    Some(RequestInfo {
        method: text(map, "method", MAX_SHORT),
        url: text(map, "url", MAX_URL),
        query_string: map.get("query_string").and_then(query_string),
        headers: pairs(map.get("headers"), MAX_HEADERS, MAX_URL),
        env: pairs(map.get("env"), MAX_HEADERS, MAX_URL),
        data: map.get("data").map(tree),
    })
}

/// A query string given as text, an object or a list of pairs, as text.
fn query_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(cap(s, MAX_URL)),
        Value::Object(_) | Value::Array(_) => {
            let joined = pairs(Some(value), MAX_HEADERS, MAX_URL)
                .into_iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join("&");
            (!joined.is_empty()).then(|| cap(&joined, MAX_URL))
        }
        _ => None,
    }
}

/// Name and value pairs from an object (values scalars or lists of scalars,
/// joined with `, `) or a list of `[name, value]` pairs.
pub(super) fn pairs(
    value: Option<&Value>,
    count: usize,
    max_value: usize,
) -> Vec<(String, String)> {
    let joined = |value: &Value| match value {
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .take(16)
                .filter_map(|item| scalar(item, max_value))
                .collect();
            (!parts.is_empty()).then(|| cap(&parts.join(", "), max_value))
        }
        other => scalar(other, max_value),
    };
    let entries: Vec<(String, String)> = match value {
        Some(Value::Object(map)) => map
            .iter()
            .filter_map(|(key, value)| Some((cap(key, MAX_NAME), joined(value)?)))
            .take(count)
            .collect(),
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(|pair| match pair.as_array()?.as_slice() {
                [key, value] => Some((cap(key.as_str()?, MAX_NAME), joined(value)?)),
                _ => None,
            })
            .take(count)
            .collect(),
        _ => Vec::new(),
    };
    entries
        .into_iter()
        .filter(|(key, _)| !key.is_empty())
        .collect()
}

/// The user interface. `ip_address` is read so that scrubbing can be shown
/// to remove it; it never reaches storage.
pub(super) fn user(value: Option<&Value>) -> Option<User> {
    let map = value?.as_object()?;
    let user = User {
        id: map.get("id").and_then(|id| scalar(id, MAX_SHORT)),
        username: text(map, "username", MAX_SHORT),
        email: text(map, "email", MAX_SHORT),
        ip_address: text(map, "ip_address", MAX_SHORT),
        data: map.get("data").map(tree),
    };
    let empty = user.id.is_none()
        && user.username.is_none()
        && user.email.is_none()
        && user.ip_address.is_none()
        && user.data.is_none();
    (!empty).then_some(user)
}

/// Breadcrumbs as a list or as `{"values": [...]}`; the newest kept.
pub(super) fn breadcrumbs(value: Option<&Value>) -> Vec<Breadcrumb> {
    let list = match value {
        Some(Value::Array(list)) => list,
        Some(Value::Object(map)) => match map.get("values") {
            Some(Value::Array(list)) => list,
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    newest(list, MAX_BREADCRUMBS)
        .iter()
        .filter_map(Value::as_object)
        .map(|crumb| Breadcrumb {
            timestamp_ms: timestamp(crumb.get("timestamp")),
            ty: text(crumb, "type", MAX_SHORT),
            category: text(crumb, "category", MAX_SHORT),
            level: level(crumb.get("level")),
            message: text(crumb, "message", MAX_CRUMB_MESSAGE),
            data: crumb.get("data").map(tree),
        })
        .collect()
}

/// Tags from an object or a list of pairs; values printed as text.
pub(super) fn tags(value: Option<&Value>) -> Vec<(String, String)> {
    pairs(value, MAX_TAGS, MAX_SHORT)
}

pub(super) fn sdk(value: Option<&Value>) -> Option<Sdk> {
    let map = value?.as_object()?;
    Some(Sdk {
        name: text(map, "name", MAX_SHORT)?,
        version: text(map, "version", MAX_SHORT),
    })
}
