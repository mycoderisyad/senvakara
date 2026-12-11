//! Parsers from one raw line of each source to a [`LogLine`].

use serde_json::{Map, Value};

use super::time::parse_rfc3339;
use super::{
    detect_level, leading_timestamp, FileClock, Level, LogLine, Origin, Position, SourceKind,
    Stream, Timestamp, MAX_MESSAGE_BYTES, MAX_RAW_LINE_BYTES,
};

/// Longest label value read from a source (unit, identifier, container).
const MAX_LABEL_BYTES: usize = 256;

/// Why a raw line gave no [`LogLine`]. Search counts such lines as
/// unreadable and goes on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LineError {
    #[error("the line is {len} bytes, over the limit of {max}")]
    TooLong { len: usize, max: usize },
    #[error("the line was cut at the read limit")]
    Cut,
    #[error("the line is not a JSON object")]
    NotJson,
    #[error("the line has no valid `{0}` field")]
    MissingField(&'static str),
    #[error("the line does not start with a timestamp")]
    NoTimestamp,
    #[error("the read started inside this line")]
    PartialLine,
}

/// Parses one line of `journalctl --output=json`.
///
/// The level is the one the message names, else `PRIORITY`: journald gives
/// every line a service writes to stdout priority 6 (and Docker's journald
/// driver gives stderr 3), whatever the program meant, so the message's
/// own word is the better witness. Fails when the line is not a JSON
/// object, is over [`MAX_RAW_LINE_BYTES`], or lacks `__REALTIME_TIMESTAMP`
/// or `__CURSOR`.
pub fn parse_journal_json(raw: &[u8], origin: &Origin) -> Result<LogLine, LineError> {
    if raw.len() > MAX_RAW_LINE_BYTES {
        return Err(LineError::TooLong {
            len: raw.len(),
            max: MAX_RAW_LINE_BYTES,
        });
    }
    let object: Map<String, Value> =
        serde_json::from_slice(trim_line_end(raw)).map_err(|_| LineError::NotJson)?;
    let field = |name: &str| object.get(name).and_then(field_bytes);
    let time = field("__REALTIME_TIMESTAMP")
        .and_then(|bytes| std::str::from_utf8(&bytes).ok()?.trim().parse::<i64>().ok())
        .and_then(Timestamp::from_unix_micros)
        .ok_or(LineError::MissingField("__REALTIME_TIMESTAMP"))?;
    let cursor = field("__CURSOR")
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|cursor| !cursor.is_empty())
        .ok_or(LineError::MissingField("__CURSOR"))?;
    let (message, truncated) = match object.get("MESSAGE") {
        // journald leaves out fields over 4096 bytes unless `--all`.
        Some(Value::Null) => (String::new(), true),
        Some(value) => field_bytes(value).map_or((String::new(), false), |b| cap_message(&b)),
        None => (String::new(), false),
    };
    let priority = field("PRIORITY")
        .and_then(|bytes| std::str::from_utf8(&bytes).ok()?.trim().parse::<u8>().ok())
        .map(Level::from_priority);
    let label = |name: &str| field(name).map(|bytes| cap_message_to(&bytes, MAX_LABEL_BYTES).0);
    let mut labels = origin.labels(SourceKind::Journald);
    labels.unit = label("_SYSTEMD_UNIT");
    labels.identifier = label("SYSLOG_IDENTIFIER");
    labels.container = label("CONTAINER_NAME");
    if labels.host.is_empty() {
        labels.host = label("_HOSTNAME").unwrap_or_default();
    }
    Ok(LogLine {
        time,
        time_inferred: false,
        labels,
        level: detect_level(&message)
            .or(priority)
            .unwrap_or(Level::Unknown),
        message,
        truncated,
        position: Position::Cursor(cursor),
    })
}

/// Parses one line of `docker logs --timestamps`: an RFC 3339 timestamp,
/// one space, the line as the container wrote it. `stream` is the pipe the
/// line came on, when the caller kept them apart. Fails when the line does
/// not start with a timestamp.
pub fn parse_container_line(
    raw: &[u8],
    container: &str,
    stream: Option<Stream>,
    origin: &Origin,
) -> Result<LogLine, LineError> {
    let raw = trim_line_end(raw);
    // The longest RFC 3339 form with nanoseconds and an offset is 35 bytes.
    // An empty line may reach us without its space, trimmed on the way.
    let (stamp, rest) = match raw.iter().take(40).position(|b| *b == b' ') {
        Some(space) => (&raw[..space], &raw[space + 1..]),
        None => (raw, &raw[raw.len()..]),
    };
    let time = std::str::from_utf8(stamp)
        .ok()
        .and_then(parse_rfc3339)
        .ok_or(LineError::NoTimestamp)?;
    let (message, truncated) = cap_message(rest);
    let mut labels = origin.labels(SourceKind::Container);
    labels.container = Some(cap_message_to(container.as_bytes(), MAX_LABEL_BYTES).0);
    labels.stream = stream;
    Ok(LogLine {
        time,
        time_inferred: false,
        labels,
        level: detect_level(&message).unwrap_or(Level::Unknown),
        message,
        truncated,
        position: Position::Time(time),
    })
}

/// Parses one line of a plain file. The leading timestamp, when found, is
/// taken off the message; without one the line takes `previous` (the time
/// of the line before, so a stack trace stays with its first line) or the
/// read time, marked as inferred. `end_offset` is the byte offset just
/// after this line in the file. Never fails.
pub fn parse_file_line(
    raw: &[u8],
    path: &str,
    clock: &FileClock,
    previous: Option<Timestamp>,
    end_offset: u64,
    origin: &Origin,
) -> LogLine {
    let (text, truncated) = cap_message(trim_line_end(raw));
    let (time, time_inferred, message) = match leading_timestamp(&text, clock) {
        // The timestamp forms are ASCII, so `used` is a char boundary.
        Some((stamp, used)) => (stamp, false, text[used..].trim_start().to_string()),
        None => (previous.unwrap_or(clock.read_time), true, text),
    };
    let mut labels = origin.labels(SourceKind::File);
    labels.path = Some(cap_message_to(path.as_bytes(), MAX_MESSAGE_BYTES).0);
    LogLine {
        time,
        time_inferred,
        labels,
        level: detect_level(&message).unwrap_or(Level::Unknown),
        message,
        truncated,
        position: Position::Offset(end_offset),
    }
}

/// The bytes of a journald field: a string, an array of byte values (not
/// valid UTF-8), or an array of values when the field repeats, of which the
/// first is taken. `None` for `null` and other shapes.
fn field_bytes(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::String(text) => Some(text.as_bytes().to_vec()),
        Value::Array(items) if items.iter().all(Value::is_number) => items
            .iter()
            .map(|item| item.as_u64().and_then(|n| u8::try_from(n).ok()))
            .collect(),
        Value::Array(items) => items.first().and_then(field_bytes),
        _ => None,
    }
}

fn trim_line_end(raw: &[u8]) -> &[u8] {
    let mut end = raw.len();
    while end > 0 && matches!(raw[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    &raw[..end]
}

/// Decodes a message, invalid UTF-8 as U+FFFD, cut at
/// [`MAX_MESSAGE_BYTES`]. Returns whether it was cut.
pub(super) fn cap_message(bytes: &[u8]) -> (String, bool) {
    cap_message_to(bytes, MAX_MESSAGE_BYTES)
}

fn cap_message_to(bytes: &[u8], max: usize) -> (String, bool) {
    let mut cut = false;
    let mut head = bytes;
    if bytes.len() > max {
        cut = true;
        // Step back over UTF-8 continuation bytes so a character is not
        // split into a replacement mark.
        let mut end = max;
        while end > max.saturating_sub(3) && end > 0 && bytes[end] & 0xC0 == 0x80 {
            end -= 1;
        }
        head = &bytes[..end];
    }
    let mut text = String::from_utf8_lossy(head).into_owned();
    if text.len() > max {
        // Each invalid byte became three bytes of U+FFFD.
        cut = true;
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    (text, cut)
}
