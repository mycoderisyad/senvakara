//! JSON access lines: nginx with the names of
//! [`NGINX_JSON_LOG_FORMAT`](super::NGINX_JSON_LOG_FORMAT), and Caddy.

use serde_json::{Map, Value};

use super::request::{cap, parse_request_line, present, referrer, seconds_to_ms, upstream_ms};
use super::text::common_log_time;
use super::{
    AccessEntry, AccessFormat, AccessLineError, Request, MAX_CLIENT_BYTES, MAX_HOST_BYTES,
    MAX_REFERRER_BYTES, MAX_USER_AGENT_BYTES,
};
use crate::logline::{leading_timestamp, FileClock, Timestamp};

/// The prefix of the logger names of Caddy's access logs
/// (`http.log.access.log0`).
const CADDY_ACCESS_LOGGER: &str = "http.log.access";

/// Parses a JSON line as whichever of the two shapes it has: Caddy's has a
/// `request` object, ours a `request` string. A line of a Caddy logger
/// other than the access log is skipped: under systemd every Caddy logger
/// writes to the same journal.
pub(super) fn parse_json(raw: &[u8]) -> Result<AccessEntry, AccessLineError> {
    if raw.iter().all(u8::is_ascii_whitespace) {
        return Err(AccessLineError::NotAccess);
    }
    let object = json_object(raw).ok_or(AccessLineError::Unreadable(AccessFormat::NginxJson))?;
    if let Some(logger) = object.get("logger").and_then(Value::as_str) {
        if !logger.starts_with(CADDY_ACCESS_LOGGER) {
            return Err(AccessLineError::NotAccess);
        }
    }
    match object.get("request") {
        Some(Value::Object(_)) => caddy(&object),
        _ => nginx(&object),
    }
}

/// The line as a JSON object, or `None`.
fn json_object(raw: &[u8]) -> Option<Map<String, Value>> {
    let start = raw.iter().position(|b| !b.is_ascii_whitespace())?;
    if raw.get(start) != Some(&b'{') {
        return None;
    }
    serde_json::from_slice(raw).ok()
}

fn nginx(object: &Map<String, Value>) -> Result<AccessEntry, AccessLineError> {
    let unreadable = AccessLineError::Unreadable(AccessFormat::NginxJson);
    let string = |name: &str| object.get(name).and_then(Value::as_str);
    let time = string("time")
        .and_then(rfc3339)
        .ok_or_else(|| unreadable.clone())?;
    let status = object
        .get("status")
        .and_then(number_or_digits)
        .and_then(|status| u16::try_from(status as u64).ok())
        .filter(|status| *status <= 999)
        .ok_or_else(|| unreadable.clone())?;
    let client = string("remote_addr").ok_or(unreadable)?;
    Ok(AccessEntry {
        format: AccessFormat::NginxJson,
        time,
        request: string("request").and_then(parse_request_line),
        status,
        bytes_sent: object
            .get("body_bytes_sent")
            .and_then(number_or_digits)
            .map(|bytes| bytes as u64),
        client: cap(client, MAX_CLIENT_BYTES),
        referrer: string("http_referer").and_then(|text| referrer(text, MAX_REFERRER_BYTES)),
        user_agent: string("http_user_agent").and_then(|text| present(text, MAX_USER_AGENT_BYTES)),
        host: string("host").and_then(|text| present(text, MAX_HOST_BYTES)),
        request_time_ms: match object.get("request_time") {
            Some(Value::Number(secs)) => secs.as_f64().filter(|s| *s >= 0.0).map(|s| s * 1000.0),
            Some(Value::String(secs)) => seconds_to_ms(secs),
            _ => None,
        },
        upstream_time_ms: string("upstream_response_time").and_then(upstream_ms),
    })
}

fn caddy(object: &Map<String, Value>) -> Result<AccessEntry, AccessLineError> {
    let unreadable = AccessLineError::Unreadable(AccessFormat::CaddyJson);
    let Some(Value::Object(request)) = object.get("request") else {
        return Err(unreadable);
    };
    let time = object
        .get("ts")
        .and_then(caddy_time)
        .ok_or_else(|| unreadable.clone())?;
    let status = object
        .get("status")
        .and_then(Value::as_u64)
        .and_then(|status| u16::try_from(status).ok())
        .filter(|status| *status <= 999)
        .ok_or_else(|| unreadable.clone())?;
    let string = |name: &str| request.get(name).and_then(Value::as_str);
    // `client_ip` is the client behind trusted proxies; `remote_ip` the
    // peer of the connection.
    let client = string("client_ip")
        .filter(|ip| !ip.is_empty())
        .or_else(|| string("remote_ip"))
        .ok_or(unreadable)?;
    let header = |name: &str| {
        let Some(Value::Object(headers)) = request.get("headers") else {
            return None;
        };
        match headers.get(name)? {
            Value::Array(values) => values.first()?.as_str(),
            value => value.as_str(),
        }
    };
    Ok(AccessEntry {
        format: AccessFormat::CaddyJson,
        time,
        request: caddy_request(string("method"), string("uri"), string("proto")),
        status,
        bytes_sent: object.get("size").and_then(Value::as_u64),
        client: cap(client, MAX_CLIENT_BYTES),
        referrer: header("Referer").and_then(|text| referrer(text, MAX_REFERRER_BYTES)),
        user_agent: header("User-Agent").and_then(|text| present(text, MAX_USER_AGENT_BYTES)),
        host: string("host").and_then(|text| present(text, MAX_HOST_BYTES)),
        request_time_ms: object.get("duration").and_then(caddy_duration_ms),
        upstream_time_ms: None,
    })
}

fn caddy_request(method: Option<&str>, uri: Option<&str>, proto: Option<&str>) -> Option<Request> {
    let method = method?;
    let uri = uri?;
    // The same checks as a request line, so garbage is malformed in both.
    match proto {
        Some(proto) => parse_request_line(&format!("{method} {uri} {proto}")),
        None => parse_request_line(&format!("{method} {uri}")),
    }
}

/// `ts`: float seconds (`unix_seconds_float`, the default), or with
/// another `time_format` milliseconds or nanoseconds told apart by size,
/// or a string in RFC 3339, ISO 8601 or `common_log` form.
fn caddy_time(value: &Value) -> Option<Timestamp> {
    match value {
        Value::Number(number) => {
            let value = number.as_f64()?;
            // Seconds stay below 1e11 until the year 5138; milliseconds
            // pass 1e11 in 1973 and nanoseconds 1e17 in 1973 too.
            let nanos = if value < 1e11 {
                value * 1e9
            } else if value < 1e14 {
                value * 1e6
            } else if value < 1e17 {
                value * 1e3
            } else {
                value
            };
            (nanos.is_finite() && nanos.abs() < 9.2e18)
                .then(|| Timestamp::from_unix_nanos(nanos as i64))
        }
        Value::String(text) => rfc3339(text).or_else(|| common_log_time(text)),
        _ => None,
    }
}

/// `duration`: seconds as a number (`duration_format seconds`, the
/// default), or a Go duration string (`string`). A number logged with
/// `duration_format ms` or `ns` cannot be told apart and is read as
/// seconds.
fn caddy_duration_ms(value: &Value) -> Option<f64> {
    match value {
        Value::Number(secs) => secs.as_f64().filter(|s| *s >= 0.0).map(|s| s * 1000.0),
        Value::String(text) => go_duration_ms(text),
        _ => None,
    }
}

/// A Go duration string such as `929.675µs`, `1.5ms` or `1m2.5s`.
fn go_duration_ms(text: &str) -> Option<f64> {
    let mut rest = text.trim();
    if rest.is_empty() || rest.len() > 64 {
        return None;
    }
    let mut total = 0.0;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let number: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let unit = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        let scale = match &rest[..unit] {
            "ns" => 1e-6,
            "us" | "µs" | "μs" => 1e-3,
            "ms" => 1.0,
            "s" => 1e3,
            "m" => 60e3,
            "h" => 3600e3,
            _ => return None,
        };
        total += number * scale;
        rest = &rest[unit..];
    }
    Some(total)
}

/// An RFC 3339 or ISO 8601 time with an offset, as a whole string.
fn rfc3339(text: &str) -> Option<Timestamp> {
    let utc = FileClock {
        read_time: Timestamp::default(),
        utc_offset_secs: 0,
    };
    match leading_timestamp(text, &utc) {
        // An offset is required: without one, `used` stops before the end
        // only when something follows, so check that one is there.
        Some((time, used)) if used == text.len() && has_offset(text) => Some(time),
        _ => None,
    }
}

fn has_offset(text: &str) -> bool {
    let tail = text.get(19..).unwrap_or("");
    tail.ends_with(['Z', 'z']) || tail.contains(['+', '-'])
}

/// A JSON number, or a string of digits (a quoted `$status`).
fn number_or_digits(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64().filter(|n| *n >= 0.0),
        Value::String(text) if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => {
            text.parse().ok()
        }
        _ => None,
    }
}
