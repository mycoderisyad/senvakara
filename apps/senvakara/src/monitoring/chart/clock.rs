//! Local time for charts: where the computer's clock is against UTC, how a moment is written,
//! and how a typed date becomes a moment. Times are Unix milliseconds everywhere else.

use chrono::{DateTime, LocalResult, NaiveDate, NaiveDateTime, Offset, TimeZone};

/// What to add to a UTC moment to get the local wall clock, in milliseconds. The functions that
/// draw take this as an argument, so tests fix the zone and the app passes [`local_offset_ms`].
pub(crate) type OffsetFn<'a> = &'a dyn Fn(i64) -> i64;

/// The computer's offset from UTC at `utc_ms`, daylight saving included.
pub(crate) fn local_offset_ms(utc_ms: i64) -> i64 {
    match chrono::Local.timestamp_millis_opt(utc_ms) {
        LocalResult::Single(moment) | LocalResult::Ambiguous(moment, _) => {
            i64::from(moment.offset().fix().local_minus_utc()) * 1000
        }
        LocalResult::None => 0,
    }
}

/// The wall clock at `utc_ms` in the zone `offset` describes.
pub(crate) fn wall_clock(utc_ms: i64, offset: OffsetFn) -> NaiveDateTime {
    DateTime::from_timestamp_millis(utc_ms + offset(utc_ms))
        .unwrap_or_default()
        .naive_utc()
}

/// The UTC moment of a wall clock in the zone `offset` describes. In the hour a clock change
/// repeats or skips, the answer is off by that hour.
pub(crate) fn from_wall_clock(local: NaiveDateTime, offset: OffsetFn) -> i64 {
    let as_utc = local.and_utc().timestamp_millis();
    // The offset is asked for at the moment itself, which needs a first guess.
    let guess = as_utc - offset(as_utc);
    as_utc - offset(guess)
}

/// A moment as the absolute fields of the time-range control show it: "2026-12-11 14:05".
pub(crate) fn field_text(utc_ms: i64, offset: OffsetFn) -> String {
    wall_clock(utc_ms, offset)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// A moment for a read-out: "Dec 11 14:05:09".
pub(crate) fn moment_text(utc_ms: i64, offset: OffsetFn) -> String {
    wall_clock(utc_ms, offset)
        .format("%b %-d %H:%M:%S")
        .to_string()
}

/// A stretch of time for a summary: "Dec 10 14:05 to Dec 11 14:05", the date once when both
/// ends share it ("Dec 11 13:05 to 14:05").
pub(crate) fn stretch_text(from_ms: i64, to_ms: i64, offset: OffsetFn) -> String {
    let (from, to) = (wall_clock(from_ms, offset), wall_clock(to_ms, offset));
    if from.date() == to.date() {
        format!("{} to {}", from.format("%b %-d %H:%M"), to.format("%H:%M"))
    } else {
        format!(
            "{} to {}",
            from.format("%b %-d %H:%M"),
            to.format("%b %-d %H:%M")
        )
    }
}

/// What the user typed as a date and time, or the sentence that says how to write one.
/// Accepts "2026-12-11 14:05", the same with seconds or with a `T`, and a date alone
/// (midnight).
pub(crate) fn parse_moment(text: &str) -> Result<NaiveDateTime, String> {
    let text = text.trim().replace('T', " ");
    for format in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(moment) = NaiveDateTime::parse_from_str(&text, format) {
            return Ok(moment);
        }
    }
    NaiveDate::parse_from_str(&text, "%Y-%m-%d")
        .ok()
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .ok_or_else(|| {
            if text.is_empty() {
                "Enter a date and time as YYYY-MM-DD HH:MM.".to_string()
            } else {
                format!("\"{text}\" is not a date and time. Write it as YYYY-MM-DD HH:MM.")
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;
    // 2026-12-11 07:05:09 UTC.
    const MOMENT: i64 = 1_796_972_709_000;

    #[test]
    fn a_moment_is_written_in_the_local_zone() {
        let jakarta = |_| 7 * HOUR;
        assert_eq!(field_text(MOMENT, &jakarta), "2026-12-11 14:05");
        assert_eq!(moment_text(MOMENT, &jakarta), "Dec 11 14:05:09");
        assert_eq!(
            stretch_text(MOMENT - HOUR, MOMENT, &jakarta),
            "Dec 11 13:05 to 14:05"
        );
        assert_eq!(
            stretch_text(MOMENT - 24 * HOUR, MOMENT, &jakarta),
            "Dec 10 14:05 to Dec 11 14:05"
        );
    }

    #[test]
    fn a_typed_date_comes_back_as_the_same_moment() {
        let jakarta = |_| 7 * HOUR;
        let typed = parse_moment(" 2026-12-11 14:05:09 ").expect("a full date and time");
        assert_eq!(from_wall_clock(typed, &jakarta), MOMENT);
        let minute = parse_moment("2026-12-11T14:05").expect("without seconds");
        assert_eq!(from_wall_clock(minute, &jakarta), MOMENT - 9_000);
        let day = parse_moment("2026-12-11").expect("a date alone");
        assert_eq!(
            field_text(from_wall_clock(day, &jakarta), &jakarta),
            "2026-12-11 00:00"
        );
    }

    #[test]
    fn something_that_is_not_a_date_gets_a_sentence_that_says_the_format() {
        for bad in ["", "yesterday", "2026-13-40 10:00", "14:05"] {
            let problem = parse_moment(bad).expect_err(bad);
            assert!(problem.contains("YYYY-MM-DD HH:MM"), "{problem}");
        }
    }
}
