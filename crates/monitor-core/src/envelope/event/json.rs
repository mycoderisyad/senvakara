//! Capped reading of untrusted JSON: strings, trees and timestamps.

use serde_json::{Map, Value};

/// Deepest level of a free-form tree (contexts, extra, breadcrumb data,
/// frame vars, request data); deeper values become `"[too deep]"`.
pub(super) const TREE_DEPTH: usize = 6;
/// Entries kept per object or array of a free-form tree.
pub(super) const TREE_WIDTH: usize = 50;
/// Values kept in one free-form tree in all.
pub(super) const TREE_NODES: usize = 1000;
/// Bytes of a string inside a free-form tree.
pub(super) const TREE_STRING: usize = 1024;
/// Bytes of an object key inside a free-form tree.
pub(super) const TREE_KEY: usize = 128;

/// `text` cut to at most `max` bytes on a character boundary, without
/// control characters other than newline and tab: NUL breaks storage, the
/// rest only hide text, and JSON writes each as six bytes (`\u0001`), so a
/// capped field could grow sixfold on the way to the desktop.
pub(crate) fn cap(text: &str, max: usize) -> String {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end)
        .unwrap_or_default()
        .chars()
        .filter(|&c| !c.is_control() || c == '\n' || c == '\t')
        .collect()
}

/// The string at `key`, capped; `None` when absent, not a string or empty
/// once capped.
pub(super) fn text(map: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(|s| cap(s, max))
        .filter(|s| !s.is_empty())
}

/// A scalar shown as text: strings as they are, numbers and booleans
/// printed; `None` for null, arrays and objects.
pub(super) fn scalar(value: &Value, max: usize) -> Option<String> {
    match value {
        Value::String(s) => Some(cap(s, max)),
        Value::Number(n) => Some(cap(&n.to_string(), max)),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// A copy of `value` within [`TREE_DEPTH`], [`TREE_WIDTH`], [`TREE_NODES`],
/// [`TREE_STRING`] and [`TREE_KEY`].
pub(super) fn tree(value: &Value) -> Value {
    let mut budget = TREE_NODES;
    copy(value, 0, &mut budget)
}

/// [`tree`] of an object; anything else gives an empty map.
pub(super) fn tree_map(value: Option<&Value>) -> Map<String, Value> {
    match value.map(tree) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn copy(value: &Value, depth: usize, budget: &mut usize) -> Value {
    *budget = budget.saturating_sub(1);
    match value {
        Value::String(s) => Value::String(cap(s, TREE_STRING)),
        Value::Array(_) | Value::Object(_) if depth >= TREE_DEPTH => {
            Value::String("[too deep]".to_owned())
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .take(TREE_WIDTH)
                .map_while(|item| (*budget > 0).then(|| copy(item, depth + 1, budget)))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .take(TREE_WIDTH)
                .map_while(|(key, item)| {
                    (*budget > 0).then(|| (cap(key, TREE_KEY), copy(item, depth + 1, budget)))
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// A timestamp as Unix milliseconds: float or integer seconds, or an RFC 3339
/// string with `Z`, an offset or no zone (read as UTC). Years 1970 to 9999.
pub(super) fn timestamp(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => {
            let seconds = n.as_f64()?;
            (seconds.is_finite() && (0.0..=MAX_SECONDS).contains(&seconds))
                .then(|| (seconds * 1000.0).round() as i64)
        }
        Value::String(s) => rfc3339(s),
        _ => None,
    }
}

/// 9999-12-31T23:59:59Z in seconds.
const MAX_SECONDS: f64 = 253_402_300_799.0;

/// Parses `YYYY-MM-DD[T ]HH:MM:SS[.fraction][Z|±HH:MM]` to Unix ms.
pub(super) fn rfc3339(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() < 19 || b.len() > 40 || !text.is_ascii() {
        return None;
    }
    let num = |from: usize, to: usize| -> Option<i64> {
        let part = text.get(from..to)?;
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    };
    let sep = |at: usize, allowed: &[u8]| b.get(at).is_some_and(|c| allowed.contains(c));
    if !(sep(4, b"-") && sep(7, b"-") && sep(10, b"Tt ") && sep(13, b":") && sep(16, b":")) {
        return None;
    }
    let (year, month, day) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hour, minute, second) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if year < 1970
        || !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut pos = 19;
    let mut millis = 0;
    if b.get(pos) == Some(&b'.') {
        let digits = b
            .get(pos + 1..)?
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        // Milliseconds from the first three digits; the rest is dropped.
        let first = text.get(pos + 1..pos + 1 + digits.min(3))?;
        millis = first.parse::<i64>().ok()? * 10i64.pow(3 - digits.min(3) as u32);
        pos += 1 + digits;
    }
    let offset_minutes = match b.get(pos..)? {
        [] | [b'Z'] | [b'z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let (h, m) = (num(pos + 1, pos + 3)?, num(pos + 4, pos + 6)?);
            if h > 23 || m > 59 {
                return None;
            }
            if *sign == b'+' {
                h * 60 + m
            } else {
                -(h * 60 + m)
            }
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second.min(59);
    Some((seconds - offset_minutes * 60) * 1000 + millis)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (year >= 1970).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year / 400;
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rfc3339_with_offsets_and_fractions_reads_as_utc() {
        // 2026-12-11T08:07:30.755Z, as Go sent it with a +07:00 offset.
        let utc = rfc3339("2026-12-11T08:07:30.755Z").unwrap();
        assert_eq!(rfc3339("2026-12-11T15:07:30.7556087+07:00"), Some(utc));
        assert_eq!(rfc3339("2026-12-11t08:07:30.755z"), Some(utc));
        assert_eq!(rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(rfc3339("2000-03-01T00:00:00-01:30"), Some(951_874_200_000));
    }

    #[test]
    fn bad_dates_are_not_read() {
        for text in [
            "2026-02-30T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-12-11T25:00:00Z",
            "2026-12-11T08:07:30.Z",
            "2026-12-11T08:07:30+0700",
            "2026-12-11T08:07:30Zjunk",
            "+026-12-11T08:07:30Z",
            "1969-12-31T23:59:59Z",
            "２０２６-12-11T08:07:30Z",
        ] {
            assert_eq!(rfc3339(text), None, "{text}");
        }
    }

    #[test]
    fn float_seconds_become_milliseconds() {
        assert_eq!(
            timestamp(Some(&json!(1796977397.824))),
            Some(1_796_977_397_824)
        );
        assert_eq!(timestamp(Some(&json!(-1))), None);
        assert_eq!(timestamp(Some(&json!(1e300))), None);
        assert_eq!(timestamp(Some(&json!(true))), None);
    }

    #[test]
    fn strings_are_cut_on_a_character_boundary() {
        assert_eq!(cap("héllo", 2), "h");
        assert_eq!(cap("a\0b", 10), "ab");
    }

    #[test]
    fn control_characters_are_dropped_but_newlines_and_tabs_stay() {
        assert_eq!(
            cap("a\u{1}b\u{1b}[31mc\r\nd\te\u{7f}\u{85}", 100),
            "ab[31mc\nd\te"
        );
        let body = json!({"release": "\u{1}".repeat(200), "environment": "prod"});
        let body = serde_json::to_vec(&body).unwrap();
        let event = crate::envelope::normalize_event(&body, None).unwrap();
        assert_eq!(event.release, None, "nothing is left of it");
        assert_eq!(event.environment.as_deref(), Some("prod"));
    }

    #[test]
    fn a_wide_deep_tree_is_cut_to_the_caps() {
        let mut deep = json!("leaf");
        for _ in 0..50 {
            deep = json!({ "x": deep });
        }
        let copied = tree(&deep);
        let mut level = &copied;
        for _ in 0..TREE_DEPTH {
            level = &level["x"];
        }
        assert_eq!(level, &json!("[too deep]"));
        let wide = Value::Array((0..10_000).map(|n| json!(n)).collect());
        assert_eq!(tree(&wide).as_array().unwrap().len(), TREE_WIDTH);
    }
}
