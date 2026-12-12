//! nginx's `combined` line, with or without the fields of
//! [`NGINX_TIMED_LOG_FORMAT`](super::NGINX_TIMED_LOG_FORMAT) after it.

use super::request::{cap, parse_request_line, present, referrer, seconds_to_ms, upstream_ms};
use super::{
    AccessEntry, AccessFormat, AccessLineError, MAX_CLIENT_BYTES, MAX_HOST_BYTES,
    MAX_REFERRER_BYTES, MAX_USER_AGENT_BYTES,
};
use crate::logline::{leading_timestamp, FileClock, Timestamp};

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Parses one line of `combined` (or the common log format, which stops
/// after the body size). Extra fields after the user agent are read when
/// they are `rt=`, `urt=` or `host=` and ignored otherwise.
pub(super) fn parse_nginx_text(raw: &[u8]) -> Result<AccessEntry, AccessLineError> {
    let raw = trim_line_end(raw);
    if raw.iter().all(u8::is_ascii_whitespace) {
        return Err(AccessLineError::NotAccess);
    }
    read_line(raw).ok_or(AccessLineError::Unreadable(AccessFormat::NginxCombined))
}

fn read_line(raw: &[u8]) -> Option<AccessEntry> {
    let mut fields = Fields { bytes: raw, at: 0 };
    let client = fields.bare()?;
    fields.space()?;
    fields.bare()?; // `-`: ident, which nginx never fills.
    fields.space()?;
    fields.bare()?; // `$remote_user`, not kept.
    fields.space()?;
    let time = common_log_time(&text(fields.bracketed()?))?;
    fields.space()?;
    let request = text(&fields.quoted()?);
    fields.space()?;
    let status = parse_status(fields.bare()?)?;
    fields.space()?;
    let bytes_sent = match fields.bare()? {
        b"-" => None,
        digits => Some(text(digits).parse::<u64>().ok()?),
    };
    let mut entry = AccessEntry {
        format: AccessFormat::NginxCombined,
        time,
        request: parse_request_line(&request),
        status,
        bytes_sent,
        client: cap(&text(client), MAX_CLIENT_BYTES),
        referrer: None,
        user_agent: None,
        host: None,
        request_time_ms: None,
        upstream_time_ms: None,
    };
    if fields.at_end() {
        return Some(entry);
    }
    fields.space()?;
    entry.referrer = referrer(&text(&fields.quoted()?), MAX_REFERRER_BYTES);
    fields.space()?;
    entry.user_agent = present(&text(&fields.quoted()?), MAX_USER_AGENT_BYTES);
    while fields.space().is_some() {
        let Some((key, value)) = fields.extra() else {
            break;
        };
        let value = text(&value);
        match key {
            b"rt" => {
                entry.format = AccessFormat::NginxTimed;
                entry.request_time_ms = seconds_to_ms(&value);
            }
            b"urt" => entry.upstream_time_ms = upstream_ms(&value),
            b"host" => entry.host = present(&value, MAX_HOST_BYTES),
            _ => {}
        }
    }
    Some(entry)
}

/// `$time_local`: `11/Dec/2026:08:43:46 +0000`. Caddy's `common_log` time
/// format is the same.
pub(super) fn common_log_time(stamp: &str) -> Option<Timestamp> {
    // dd/Mon/yyyy:HH:MM:SS +zzzz
    let bytes = stamp.as_bytes();
    if bytes.len() != 26 || bytes.get(2) != Some(&b'/') || bytes.get(6) != Some(&b'/') {
        return None;
    }
    let month = MONTHS.iter().position(|m| stamp.get(3..6) == Some(*m))? + 1;
    let day = stamp.get(0..2)?;
    let year = stamp.get(7..11)?;
    let clock = stamp.get(12..20)?;
    let offset = stamp.get(21..26)?;
    if bytes.get(11) != Some(&b':') || bytes.get(20) != Some(&b' ') {
        return None;
    }
    let iso = format!("{year}-{month:02}-{day}T{clock}{offset}");
    let utc = FileClock {
        read_time: Timestamp::default(),
        utc_offset_secs: 0,
    };
    // A whole match only: a bad offset would stop the parse short of it
    // and be taken as local time.
    match leading_timestamp(&iso, &utc) {
        Some((time, used)) if used == iso.len() => Some(time),
        _ => None,
    }
}

/// A status of one to three digits.
fn parse_status(digits: &[u8]) -> Option<u16> {
    if digits.is_empty() || digits.len() > 3 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(digits.iter().fold(0, |n, d| n * 10 + u16::from(d - b'0')))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn trim_line_end(raw: &[u8]) -> &[u8] {
    let mut end = raw.len();
    while end > 0 && matches!(raw[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    &raw[..end]
}

/// A cursor over the fields of one line.
struct Fields<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Fields<'a> {
    fn at_end(&self) -> bool {
        self.at >= self.bytes.len()
    }

    fn space(&mut self) -> Option<()> {
        (self.bytes.get(self.at) == Some(&b' ')).then(|| self.at += 1)
    }

    /// Bytes up to the next space or the end; never empty.
    fn bare(&mut self) -> Option<&'a [u8]> {
        let rest = self.bytes.get(self.at..)?;
        let len = rest.iter().position(|b| *b == b' ').unwrap_or(rest.len());
        self.at += len;
        (len > 0).then(|| &rest[..len])
    }

    /// `[...]`, without the brackets.
    fn bracketed(&mut self) -> Option<&'a [u8]> {
        let rest = self.bytes.get(self.at..)?;
        if rest.first() != Some(&b'[') {
            return None;
        }
        let close = rest.iter().position(|b| *b == b']')?;
        self.at += close + 1;
        rest.get(1..close)
    }

    /// `"..."`, unescaped: nginx writes `"`, `\` and bytes outside
    /// printable ASCII as `\xXX`; `\"` and `\\` are read too. With
    /// `escape=none` a quote may stand inside the value, so only a quote
    /// followed by a space or the end closes it.
    fn quoted(&mut self) -> Option<Vec<u8>> {
        if self.bytes.get(self.at) != Some(&b'"') {
            return None;
        }
        let mut value = Vec::new();
        let mut at = self.at + 1;
        loop {
            match *self.bytes.get(at)? {
                b'\\' => match self.bytes.get(at + 1).copied() {
                    Some(b'x') => match self.bytes.get(at + 2..at + 4).and_then(hex_byte) {
                        Some(byte) => {
                            value.push(byte);
                            at += 4;
                        }
                        None => {
                            value.push(b'\\');
                            at += 1;
                        }
                    },
                    Some(next @ (b'"' | b'\\')) => {
                        value.push(next);
                        at += 2;
                    }
                    _ => {
                        value.push(b'\\');
                        at += 1;
                    }
                },
                b'"' if matches!(self.bytes.get(at + 1), None | Some(b' ')) => {
                    self.at = at + 1;
                    return Some(value);
                }
                byte => {
                    value.push(byte);
                    at += 1;
                }
            }
        }
    }

    /// An extra field: `key=value`, `key="value"`, or a field without a
    /// key, which comes back with an empty key.
    fn extra(&mut self) -> Option<(&'a [u8], Vec<u8>)> {
        if self.bytes.get(self.at) == Some(&b'"') {
            return Some((b"", self.quoted()?));
        }
        let rest = self.bytes.get(self.at..)?;
        let token_end = rest.iter().position(|b| *b == b' ').unwrap_or(rest.len());
        let Some(equals) = rest[..token_end].iter().position(|b| *b == b'=') else {
            return Some((b"", self.bare()?.to_vec()));
        };
        let key = &rest[..equals];
        self.at += equals + 1;
        let value = if self.bytes.get(self.at) == Some(&b'"') {
            self.quoted()?
        } else {
            self.bare().unwrap_or_default().to_vec()
        };
        Some((key, value))
    }
}

fn hex_byte(pair: &[u8]) -> Option<u8> {
    let digit = |b: u8| char::from(b).to_digit(16);
    match pair {
        [high, low] => Some((digit(*high)? * 16 + digit(*low)?) as u8),
        _ => None,
    }
}
