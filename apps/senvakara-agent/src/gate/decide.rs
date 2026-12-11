//! The allow-list of the Docker gate, from the Docker Engine API reference
//! (v1.57): what may be asked, with which query parameters, and the request
//! the gate sends in its place.
//!
//! - `GET /containers/json` with `all`, `limit`;
//! - `GET /containers/{id}/logs` with `stdout`, `stderr`, `timestamps`,
//!   `follow`, `since`, `until`, `tail`;
//! - `GET /containers/{id}/stats` with `stream`, `one-shot` (one sample or a
//!   stream: both are reads);
//! - `GET /events` with `since`, `until` and `filters`, which is required and
//!   limited to container events of [`EVENTS`].
//!
//! Each path may start with an API version (`/v1.47`). `{id}` is 12 to 64
//! lowercase hex characters or a container name by Docker's rule
//! ([`valid_container_name`]). Anything else is refused: another method,
//! another path (inspect, export, archive, exec, attach, images, the
//! daemon), `..`, `//`, any `%` in the path (an encoded slash), `+` or a
//! repeated or unknown parameter in the query, a value of the wrong form.
//!
//! The forwarded target is rebuilt from the checked parts with the gate's
//! own encoding, and a `filters` value is forwarded as the JSON the gate
//! re-serialised from what it checked, so Docker never sees a byte the gate
//! did not decide on.

use std::fmt;

use senvakara_monitor_core::logquery::valid_container_name;
use serde_json::{Map, Value};

/// Longest request target accepted.
const MAX_TARGET: usize = 2048;

/// Longest decoded query value (a `filters` document).
const MAX_VALUE: usize = 1024;

/// Most items in one `filters` list.
const MAX_FILTER_ITEMS: usize = 16;

/// Container events an `/events` filter may ask for. Leaves out `exec_*`
/// (they carry the command line), `attach`, `copy`, `export`, `top`,
/// `commit` and `archive-path`.
pub const EVENTS: [&str; 13] = [
    "create",
    "destroy",
    "die",
    "health_status",
    "kill",
    "oom",
    "pause",
    "rename",
    "restart",
    "start",
    "stop",
    "unpause",
    "update",
];

/// The gate's answer to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allowed(Upstream),
    Refused(Refusal),
}

/// Why a request was refused; shown to the client and logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Only `GET` is ever forwarded.
    Method,
    /// The path is not on the allow-list.
    Path,
    /// The target has characters or sequences the gate never forwards.
    Target(&'static str),
    /// A query parameter is unknown, repeated or of the wrong form.
    Query(&'static str),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Method => f.write_str("only GET is allowed"),
            Self::Path => f.write_str("this path is not on the gate's allow-list"),
            Self::Target(why) | Self::Query(why) => f.write_str(why),
        }
    }
}

/// A request the gate sends to Docker in place of the client's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    target: String,
}

impl Upstream {
    /// Path and query as sent to Docker.
    pub fn target(&self) -> &str {
        &self.target
    }

    /// The complete request head: the client's headers are not carried over.
    pub fn request(&self) -> String {
        format!(
            "GET {} HTTP/1.1\r\nHost: docker\r\nUser-Agent: senvakara-docker-gate\r\n\
             Connection: close\r\n\r\n",
            self.target
        )
    }
}

/// The four kinds of request on the list.
#[derive(Clone, Copy)]
enum Endpoint {
    List,
    Logs,
    Stats,
    Events,
}

/// Decides one request from its method and request target.
pub fn decide(method: &str, target: &str) -> Decision {
    if method != "GET" {
        return Decision::Refused(Refusal::Method);
    }
    match checked(target) {
        Ok(target) => Decision::Allowed(Upstream { target }),
        Err(refusal) => Decision::Refused(refusal),
    }
}

fn checked(target: &str) -> Result<String, Refusal> {
    if target.len() > MAX_TARGET {
        return Err(Refusal::Target("the target is too long"));
    }
    if !target.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Refusal::Target(
            "the target has spaces, control or non-ASCII characters",
        ));
    }
    if !target.starts_with('/') {
        return Err(Refusal::Target("only an origin-form target is accepted"));
    }
    if target.contains("..") || target.contains("//") {
        return Err(Refusal::Target("the target holds `..` or `//`"));
    }
    if target.contains('#') || target.contains('\\') {
        return Err(Refusal::Target("the target holds `#` or `\\`"));
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    if path.contains('%') {
        return Err(Refusal::Target("the path is percent-encoded"));
    }
    let mut segments: Vec<&str> = path[1..].split('/').collect();
    let version = match segments.first() {
        Some(first) if is_api_version(first) => Some(segments.remove(0)),
        _ => None,
    };
    let endpoint = match segments.as_slice() {
        ["containers", "json"] => Endpoint::List,
        ["containers", id, "logs"] if valid_id(id) => Endpoint::Logs,
        ["containers", id, "stats"] if valid_id(id) => Endpoint::Stats,
        ["events"] => Endpoint::Events,
        _ => return Err(Refusal::Path),
    };
    let pairs = query.map(parse_query).transpose()?.unwrap_or_default();
    let pairs = check_params(endpoint, pairs)?;
    let mut out = String::new();
    if let Some(version) = version {
        out.push('/');
        out.push_str(version);
    }
    for segment in &segments {
        out.push('/');
        out.push_str(segment);
    }
    for (n, (key, value)) in pairs.iter().enumerate() {
        out.push(if n == 0 { '?' } else { '&' });
        out.push_str(key);
        out.push('=');
        out.push_str(&encode(value));
    }
    Ok(out)
}

/// `v1.47`: the optional API version prefix.
fn is_api_version(segment: &str) -> bool {
    let Some(rest) = segment.strip_prefix('v') else {
        return false;
    };
    let Some((major, minor)) = rest.split_once('.') else {
        return false;
    };
    let digits = |s: &str, max: usize| {
        !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit())
    };
    digits(major, 2) && digits(minor, 3)
}

/// A container id (12 to 64 lowercase hex characters) or name.
fn valid_id(id: &str) -> bool {
    let hex = (12..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    hex || valid_container_name(id)
}

/// `key=value` pairs, values percent-decoded; a key at most once.
fn parse_query(query: &str) -> Result<Vec<(&str, String)>, Refusal> {
    if query.contains('+') {
        return Err(Refusal::Query("`+` in the query is ambiguous; use %20"));
    }
    let mut pairs: Vec<(&str, String)> = Vec::new();
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(Refusal::Query("every query parameter needs a value"));
        };
        let key_ok = !key.is_empty()
            && key.len() <= 16
            && key.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
        if !key_ok {
            return Err(Refusal::Query("a query parameter has a malformed name"));
        }
        if pairs.iter().any(|(seen, _)| *seen == key) {
            return Err(Refusal::Query("a query parameter is repeated"));
        }
        pairs.push((key, decode(value)?));
    }
    Ok(pairs)
}

fn decode(value: &str) -> Result<String, Refusal> {
    let bad = Refusal::Query("a query value is badly percent-encoded");
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).ok_or(bad)?;
            let text = std::str::from_utf8(hex).map_err(|_| bad)?;
            out.push(u8::from_str_radix(text, 16).map_err(|_| bad)?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let text = String::from_utf8(out).map_err(|_| bad)?;
    if text.len() > MAX_VALUE || text.chars().any(char::is_control) {
        return Err(Refusal::Query(
            "a query value is too long or has control characters",
        ));
    }
    Ok(text)
}

/// Percent-encodes everything but the unreserved characters (RFC 3986).
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Checks every parameter against the endpoint's list; `filters` comes back
/// re-serialised.
fn check_params(
    endpoint: Endpoint,
    pairs: Vec<(&str, String)>,
) -> Result<Vec<(&str, String)>, Refusal> {
    let unknown = Refusal::Query("a query parameter is not allowed here");
    let mut out = Vec::with_capacity(pairs.len());
    for (key, value) in pairs {
        let value = match (endpoint, key) {
            (Endpoint::List, "all")
            | (Endpoint::Logs, "stdout" | "stderr" | "timestamps" | "follow")
            | (Endpoint::Stats, "stream" | "one-shot") => boolean(value)?,
            (Endpoint::List, "limit") => number(value, 1_000)?,
            (Endpoint::Logs, "tail") if value == "all" => value,
            (Endpoint::Logs, "tail") => number(value, 100_000)?,
            (Endpoint::Logs | Endpoint::Events, "since" | "until") => timestamp(value)?,
            (Endpoint::Events, "filters") => event_filters(&value)?,
            _ => return Err(unknown),
        };
        out.push((key, value));
    }
    if matches!(endpoint, Endpoint::Events) && !out.iter().any(|(key, _)| *key == "filters") {
        return Err(Refusal::Query(
            "/events needs a filters parameter limited to container events",
        ));
    }
    Ok(out)
}

fn boolean(value: String) -> Result<String, Refusal> {
    match value.as_str() {
        "0" | "1" | "true" | "false" => Ok(value),
        _ => Err(Refusal::Query("a switch must be 0, 1, true or false")),
    }
}

fn number(value: String, max: u64) -> Result<String, Refusal> {
    let ok = !value.is_empty()
        && value.len() <= 6
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u64>().is_ok_and(|n| n <= max);
    if ok {
        Ok(value)
    } else {
        Err(Refusal::Query("a count is not a small whole number"))
    }
}

/// Unix seconds, optionally with a fraction: `1765440000` or
/// `1765440000.250000000`.
fn timestamp(value: String) -> Result<String, Refusal> {
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (value.as_str(), None),
    };
    let digits = |s: &str, max: usize| {
        !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit())
    };
    if digits(whole, 12) && fraction.is_none_or(|f| digits(f, 9)) {
        Ok(value)
    } else {
        Err(Refusal::Query("a time must be Unix seconds"))
    }
}

/// `{"type":["container"],"event":[...],"container":[...]}`: container
/// events only, by name from [`EVENTS`], optionally for named containers.
fn event_filters(text: &str) -> Result<String, Refusal> {
    let bad = Refusal::Query(
        "filters must be {\"type\":[\"container\"],\"event\":[...]} with known container events",
    );
    let value: Value = serde_json::from_str(text).map_err(|_| bad)?;
    let Value::Object(map) = value else {
        return Err(bad);
    };
    let list = |key: &str| -> Result<Option<Vec<String>>, Refusal> {
        let Some(value) = map.get(key) else {
            return Ok(None);
        };
        let items = value.as_array().ok_or(bad)?;
        if items.is_empty() || items.len() > MAX_FILTER_ITEMS {
            return Err(bad);
        }
        let strings: Option<Vec<String>> = items
            .iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect();
        strings.ok_or(bad).map(Some)
    };
    if map
        .keys()
        .any(|k| !matches!(k.as_str(), "type" | "event" | "container"))
    {
        return Err(bad);
    }
    if list("type")? != Some(vec!["container".to_string()]) {
        return Err(bad);
    }
    let events = list("event")?.ok_or(bad)?;
    if !events.iter().all(|e| EVENTS.contains(&e.as_str())) {
        return Err(bad);
    }
    let containers = list("container")?;
    if let Some(names) = &containers {
        if !names.iter().all(|n| valid_id(n)) {
            return Err(bad);
        }
    }
    // Inserted in key order, so the text is the same whether the map keeps
    // insertion order or sorts.
    let mut out = Map::new();
    if let Some(names) = containers {
        out.insert("container".into(), Value::from(names));
    }
    out.insert("event".into(), Value::from(events));
    out.insert("type".into(), Value::from(vec!["container"]));
    serde_json::to_string(&Value::Object(out)).map_err(|_| bad)
}
