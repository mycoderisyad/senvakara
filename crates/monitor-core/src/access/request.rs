//! The request line, and the caps every kept field goes through.

use super::{Request, MAX_METHOD_BYTES, MAX_PATH_BYTES};

/// Longest protocol token kept (`HTTP/1.1`); longer is garbage.
const MAX_PROTOCOL_BYTES: usize = 16;

/// Reads `METHOD target [protocol]`, or `None` when the line is missing
/// (`-`, empty) or garbage. The method is a token of capitals, digits, `-`
/// and `_` (what real methods use); the target has no control character
/// and starts with `/`, `*` or a scheme, except for `CONNECT`.
pub(super) fn parse_request_line(line: &str) -> Option<Request> {
    let mut parts = line.split(' ');
    let method = parts.next()?;
    let target = parts.next()?;
    let protocol = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let method_ok = !method.is_empty()
        && method.len() <= MAX_METHOD_BYTES
        && method
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_uppercase())
        && method
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if !method_ok || target.is_empty() || target.chars().any(char::is_control) {
        return None;
    }
    if let Some(protocol) = protocol {
        let version_ok = protocol.len() <= MAX_PROTOCOL_BYTES
            && protocol.strip_prefix("HTTP/").is_some_and(|version| {
                !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            });
        if !version_ok {
            return None;
        }
    }
    let (path, has_query) = request_path(method, target)?;
    Some(Request {
        method: method.to_string(),
        path,
        has_query,
        protocol: protocol.map(str::to_string),
    })
}

/// The path of a request target, without query string or fragment, and
/// whether a query string was there.
fn request_path(method: &str, target: &str) -> Option<(String, bool)> {
    if method == "CONNECT" {
        return Some((cap(target, MAX_PATH_BYTES), false));
    }
    let path = if target.starts_with('/') || target == "*" {
        target
    } else {
        let rest = ["http://", "https://"]
            .iter()
            .find_map(|scheme| strip_prefix_ignore_case(target, scheme))?;
        rest.find('/').map_or("/", |slash| &rest[slash..])
    };
    let end = path.find(['?', '#']).unwrap_or(path.len());
    let has_query = path[end..].starts_with('?');
    Some((cap(&path[..end], MAX_PATH_BYTES), has_query))
}

/// A referrer without query string or fragment, `None` for `-` or empty.
pub(super) fn referrer(text: &str, max: usize) -> Option<String> {
    let end = text.find(['?', '#']).unwrap_or(text.len());
    present(&text[..end], max)
}

/// The value capped, `None` for nginx's `-` (a variable with no value) or
/// an empty value.
pub(super) fn present(text: &str, max: usize) -> Option<String> {
    (!text.is_empty() && text != "-").then(|| cap(text, max))
}

/// Cuts text at a character boundary at or before `max` bytes.
pub(super) fn cap(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// Seconds with a fraction, as nginx prints `$request_time`, in
/// milliseconds. `None` for `-`, a negative value or not a number.
pub(super) fn seconds_to_ms(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let secs: f64 = text.parse().ok()?;
    secs.is_finite().then_some(secs * 1000.0)
}

/// nginx's `$upstream_response_time`: one time per upstream tried,
/// separated by `, ` and, across an internal redirect, ` : `. The sum is
/// the time spent on upstreams; `-` parts (no response) count nothing.
/// `None` when no part is a time.
pub(super) fn upstream_ms(text: &str) -> Option<f64> {
    let mut total = None;
    for part in text.split([',', ':']) {
        if let Some(ms) = seconds_to_ms(part) {
            total = Some(total.unwrap_or(0.0) + ms);
        }
    }
    total
}
