//! The envelope grammar of the SDK documentation:
//! `Envelope = Headers { "\n" Item } [ "\n" ]`, `Item = Headers "\n" Payload`.
//!
//! A header is one line of JSON. A payload with a declared `length` is
//! exactly that many bytes and is followed by `\n` or the end; a payload
//! without one runs to the next `\n`. Lengths are compared with what is left
//! before anything is sliced, so a truncated envelope or a huge declared
//! length is refused without allocating. Only the `event` payload is kept,
//! as a slice of the input; every other item is skipped unread.

use serde_json::Value;

use super::{Limits, Reason};

/// What an item type means to intake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// An error or message event: kept.
    Event,
    /// A type the documentation names that intake accepts and drops.
    Dropped,
    /// A type intake does not know: skipped and counted.
    Unknown,
}

impl ItemKind {
    /// The kind of an item `type`.
    pub fn of(item_type: &str) -> Self {
        match item_type {
            "event" => Self::Event,
            "session" | "sessions" | "client_report" | "transaction" | "span" | "otel_span"
            | "profile" | "profile_chunk" | "replay_event" | "replay_recording"
            | "replay_video" | "log" | "otel_log" | "trace_metric" | "statsd"
            | "metric_buckets" | "metric_meta" | "attachment" | "check_in" | "feedback"
            | "user_report" | "security" | "raw_security" | "form_data" | "unreal_report"
            | "nel" => Self::Dropped,
            _ => Self::Unknown,
        }
    }
}

/// A parsed envelope. The event payload borrows from the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope<'a> {
    /// The header's `event_id`, when it is a valid id (32 hex digits, or a
    /// dashed UUID), as 32 lowercase hex digits.
    pub event_id: Option<String>,
    /// The header's `dsn`, when it is a string.
    pub dsn: Option<String>,
    /// The payload of the `event` item, if there is one.
    pub event: Option<&'a [u8]>,
    /// Items of a known type accepted and dropped.
    pub dropped: u32,
    /// Items of an unknown type skipped.
    pub unknown: u32,
}

/// Parses a decompressed envelope.
///
/// Fails with [`Reason::MalformedEnvelope`] when the grammar is broken (a
/// header that is not one JSON object, an item without `type`, a `length`
/// that is not a whole number or runs past the end, a byte other than `\n`
/// after a sized payload, two `event` items), with [`Reason::TooManyItems`]
/// past `limits.max_items`, and with [`Reason::EventTooLarge`] for an event
/// over `limits.max_event`.
pub fn parse_envelope<'a>(bytes: &'a [u8], limits: &Limits) -> Result<Envelope<'a>, Reason> {
    let (line, mut pos) = header_line(bytes, 0, limits)?;
    let header = json_object(line)?;
    let mut envelope = Envelope {
        event_id: header
            .get("event_id")
            .and_then(Value::as_str)
            .and_then(event_id),
        dsn: header.get("dsn").and_then(Value::as_str).map(str::to_owned),
        event: None,
        dropped: 0,
        unknown: 0,
    };
    let mut items = 0usize;
    while pos < bytes.len() {
        let rest = bytes.get(pos..).unwrap_or_default();
        if rest.iter().all(|&b| b == b'\n') {
            break;
        }
        items += 1;
        if items > limits.max_items {
            return Err(Reason::TooManyItems);
        }
        let (line, start) = header_line(bytes, pos, limits)?;
        let item = json_object(line)?;
        let kind = item
            .get("type")
            .and_then(Value::as_str)
            .map(ItemKind::of)
            .ok_or(Reason::MalformedEnvelope)?;
        let declared = match item.get("length") {
            None | Some(Value::Null) => None,
            Some(length) => Some(length.as_u64().ok_or(Reason::MalformedEnvelope)?),
        };
        let (payload, next) = payload(bytes, start, declared, kind, limits)?;
        pos = next;
        match kind {
            ItemKind::Event if envelope.event.is_some() => return Err(Reason::MalformedEnvelope),
            ItemKind::Event => envelope.event = Some(payload),
            ItemKind::Dropped => envelope.dropped += 1,
            ItemKind::Unknown => envelope.unknown += 1,
        }
    }
    Ok(envelope)
}

/// The line starting at `pos` without its `\n`, and where the next starts.
fn header_line<'a>(
    bytes: &'a [u8],
    pos: usize,
    limits: &Limits,
) -> Result<(&'a [u8], usize), Reason> {
    let rest = bytes.get(pos..).unwrap_or_default();
    let window = rest.get(..=limits.max_header_line).unwrap_or(rest);
    match window.iter().position(|&b| b == b'\n') {
        Some(end) => Ok((window.get(..end).unwrap_or_default(), pos + end + 1)),
        None if rest.len() <= limits.max_header_line => Ok((rest, bytes.len())),
        None => Err(Reason::MalformedEnvelope),
    }
}

fn json_object(line: &[u8]) -> Result<serde_json::Map<String, Value>, Reason> {
    match serde_json::from_slice(line) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(Reason::MalformedEnvelope),
    }
}

/// The payload starting at `start`, and where the next item starts.
fn payload<'a>(
    bytes: &'a [u8],
    start: usize,
    declared: Option<u64>,
    kind: ItemKind,
    limits: &Limits,
) -> Result<(&'a [u8], usize), Reason> {
    let rest = bytes.get(start..).unwrap_or_default();
    let (body, next) = match declared {
        Some(length) => {
            let length = usize::try_from(length).map_err(|_| Reason::MalformedEnvelope)?;
            if kind == ItemKind::Event && length > limits.max_event {
                return Err(Reason::EventTooLarge);
            }
            let body = rest.get(..length).ok_or(Reason::MalformedEnvelope)?;
            match rest.get(length) {
                None => (body, bytes.len()),
                Some(b'\n') => (body, start + length + 1),
                Some(_) => return Err(Reason::MalformedEnvelope),
            }
        }
        None => match rest.iter().position(|&b| b == b'\n') {
            Some(end) => (rest.get(..end).unwrap_or_default(), start + end + 1),
            None => (rest, bytes.len()),
        },
    };
    if kind == ItemKind::Event && body.len() > limits.max_event {
        return Err(Reason::EventTooLarge);
    }
    Ok((body, next))
}

/// An event id as 32 lowercase hex digits: from 32 hex digits or a dashed
/// UUID; anything else is `None`.
pub(super) fn event_id(raw: &str) -> Option<String> {
    let plain: String = if raw.len() == 36 {
        raw.chars().filter(|&c| c != '-').collect()
    } else {
        raw.to_owned()
    };
    (plain.len() == 32 && plain.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| plain.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &[u8]) -> Result<Envelope<'_>, Reason> {
        parse_envelope(text, &Limits::default())
    }

    #[test]
    fn items_with_and_without_length_are_read() {
        let text = b"{\"event_id\":\"9ec79c33ec9942ab8353589fcb2e04dc\"}\n\
            {\"type\":\"attachment\",\"length\":10}\n\
            helloworld\n\
            {\"type\":\"event\"}\n\
            {\"message\":\"hi\"}\n";
        let envelope = parse(text).unwrap();
        assert_eq!(envelope.event, Some(&b"{\"message\":\"hi\"}"[..]));
        assert_eq!(envelope.dropped, 1);
        assert_eq!(
            envelope.event_id.as_deref(),
            Some("9ec79c33ec9942ab8353589fcb2e04dc")
        );
    }

    #[test]
    fn a_sized_payload_may_hold_newlines_and_end_without_one() {
        let text = b"{}\n{\"type\":\"event\",\"length\":6}\n{\n\"a\"}";
        assert_eq!(parse(text).unwrap().event, Some(&b"{\n\"a\"}"[..]));
    }

    #[test]
    fn a_zero_length_item_and_an_empty_envelope_are_fine() {
        let text = b"{}\n{\"type\":\"attachment\",\"length\":0}\n\n";
        assert_eq!(parse(text).unwrap().dropped, 1);
        assert_eq!(parse(b"{}").unwrap().event, None);
        assert_eq!(parse(b"{}\n").unwrap().event, None);
    }

    #[test]
    fn unknown_types_are_counted_not_refused() {
        let text = b"{}\n{\"type\":\"made_up\"}\n{}\n{\"type\":\"event\"}\n{}\n";
        let envelope = parse(text).unwrap();
        assert_eq!(envelope.unknown, 1);
        assert!(envelope.event.is_some());
    }

    #[test]
    fn broken_grammar_is_refused() {
        for text in [
            &b""[..],
            b"not json\n",
            b"[]\n",
            b"{}\n{\"length\":2}\n{}\n",
            b"{}\n{\"type\":\"event\",\"length\":-1}\n{}\n",
            b"{}\n{\"type\":\"event\",\"length\":1.5}\n{}\n",
            b"{}\n{\"type\":\"event\",\"length\":\"2\"}\n{}\n",
            b"{}\n{\"type\":\"event\",\"length\":2}\n{}x\n",
            b"{}\n{\"type\":\"event\",\"length\":2}\n{}\r\n",
            b"{}\n{\"type\":\"event\"}\n{}\n{\"type\":\"event\"}\n{}\n",
            b"{}\n\n{\"type\":\"event\"}\n{}\n",
        ] {
            assert_eq!(parse(text), Err(Reason::MalformedEnvelope), "{text:?}");
        }
    }

    #[test]
    fn dashed_ids_are_folded_and_bad_ids_dropped() {
        assert_eq!(
            event_id("9EC79C33-EC99-42AB-8353-589FCB2E04DC").as_deref(),
            Some("9ec79c33ec9942ab8353589fcb2e04dc")
        );
        assert_eq!(event_id("xyz"), None);
        assert_eq!(event_id("\"><script>"), None);
    }
}
