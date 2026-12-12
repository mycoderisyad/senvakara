//! UTC timestamps with nanoseconds, and the timestamp forms log lines start
//! with.

use serde::{Deserialize, Serialize};

const NANOS_PER_SEC: i64 = 1_000_000_000;
const SECS_PER_DAY: i64 = 86_400;
const MONTHS: [&[u8; 3]; 12] = [
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
];

/// Nanoseconds since 1970-01-01 00:00:00 UTC. The range of `i64` covers the
/// years 1678 to 2261.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Timestamp(i64);

impl Timestamp {
    pub const fn from_unix_nanos(nanos: i64) -> Timestamp {
        Timestamp(nanos)
    }

    /// Fails when the value is outside the range of [`Timestamp`].
    pub fn from_unix_micros(micros: i64) -> Option<Timestamp> {
        micros.checked_mul(1_000).map(Timestamp)
    }

    /// Fails when the value is outside the range of [`Timestamp`].
    pub fn from_unix_secs(secs: i64) -> Option<Timestamp> {
        secs.checked_mul(NANOS_PER_SEC).map(Timestamp)
    }

    pub const fn unix_nanos(self) -> i64 {
        self.0
    }

    /// Whole seconds, rounded down.
    pub fn unix_secs_floor(self) -> i64 {
        self.0.div_euclid(NANOS_PER_SEC)
    }

    /// Whole seconds, rounded up.
    pub fn unix_secs_ceil(self) -> i64 {
        let floor = self.unix_secs_floor();
        if self.0.rem_euclid(NANOS_PER_SEC) == 0 {
            floor
        } else {
            floor + 1
        }
    }

    /// Adds seconds, saturating at the ends of the range.
    pub fn saturating_add_secs(self, secs: i64) -> Timestamp {
        Timestamp(self.0.saturating_add(secs.saturating_mul(NANOS_PER_SEC)))
    }

    /// RFC 3339 in UTC with nine fraction digits, the form `docker logs`
    /// accepts for `--since` and `--until`: `2026-12-11T10:00:00.000000000Z`.
    pub fn to_rfc3339(self) -> String {
        let secs = self.unix_secs_floor();
        let nanos = self.0.rem_euclid(NANOS_PER_SEC);
        let (year, month, day) = civil_from_days(secs.div_euclid(SECS_PER_DAY));
        let of_day = secs.rem_euclid(SECS_PER_DAY);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{nanos:09}Z",
            of_day / 3600,
            of_day % 3600 / 60,
            of_day % 60
        )
    }
}

/// What a file line needs to place a local time: the time the read was
/// made and the host's offset from UTC (read once, for example with
/// `date +%z`). Lines with no time take the time of the line before, or
/// `read_time`; syslog lines, which have no year, take the year that puts
/// them at or before `read_time`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileClock {
    pub read_time: Timestamp,
    pub utc_offset_secs: i32,
}

/// Finds a timestamp at the start of a file line and returns it with the
/// number of bytes it took, or `None`. Forms:
///
/// - RFC 3339 and ISO 8601: `2026-12-11T10:00:00.123Z`, a space instead of
///   `T`, an offset (`+07:00`, `+0700`, `+07`) or none (local time).
/// - Python logging and fail2ban: `2026-12-11 10:00:00,123` (local).
/// - nginx error log: `2026/12/11 10:00:00` (local).
/// - syslog: `Dec 11 10:00:00`, the day maybe padded with a space (local,
///   year from [`FileClock`]).
pub fn leading_timestamp(line: &str, clock: &FileClock) -> Option<(Timestamp, usize)> {
    let bytes = line.as_bytes();
    numeric_timestamp(bytes, clock.utc_offset_secs).or_else(|| syslog_timestamp(bytes, clock))
}

/// Parses a whole RFC 3339 timestamp, such as the prefix of a `docker logs
/// --timestamps` line. An offset is required.
pub(crate) fn parse_rfc3339(text: &str) -> Option<Timestamp> {
    let bytes = text.as_bytes();
    let mut scan = Scan { bytes, at: 0 };
    let date = scan.date(b'-')?;
    if !scan.eat(b'T') && !scan.eat(b't') {
        return None;
    }
    let (time, nanos) = scan.time()?;
    let offset = scan.offset()?;
    (scan.at == bytes.len()).then_some(())?;
    to_timestamp(date, time, nanos, offset)
}

fn numeric_timestamp(bytes: &[u8], local_offset: i32) -> Option<(Timestamp, usize)> {
    let mut scan = Scan { bytes, at: 0 };
    let separator = *bytes.get(4)?;
    if separator != b'-' && separator != b'/' {
        return None;
    }
    let date = scan.date(separator)?;
    let t_allowed = separator == b'-';
    if !(scan.eat(b' ') || (t_allowed && (scan.eat(b'T') || scan.eat(b't')))) {
        return None;
    }
    let (time, nanos) = scan.time()?;
    let before_offset = scan.at;
    let offset = if t_allowed {
        // One space may stand before a numeric offset; `- app` is no offset.
        scan.eat(b' ');
        scan.offset()
    } else {
        None
    };
    let offset = offset.unwrap_or_else(|| {
        scan.at = before_offset;
        local_offset
    });
    Some((to_timestamp(date, time, nanos, offset)?, scan.at))
}

fn syslog_timestamp(bytes: &[u8], clock: &FileClock) -> Option<(Timestamp, usize)> {
    let name = bytes.get(..3)?;
    let month = MONTHS.iter().position(|m| m.as_slice() == name)? as u32 + 1;
    let mut scan = Scan { bytes, at: 3 };
    if !scan.eat(b' ') {
        return None;
    }
    scan.eat(b' ');
    let day = match scan.number(2) {
        Some(day) => day,
        None => scan.number(1)?,
    };
    if !scan.eat(b' ') {
        return None;
    }
    let (time, nanos) = scan.time()?;
    let offset = clock.utc_offset_secs;
    let local_now = clock.read_time.saturating_add_secs(i64::from(offset));
    let (this_year, _, _) = civil_from_days(local_now.unix_secs_floor().div_euclid(SECS_PER_DAY));
    let at = |year| to_timestamp((year, month, day), time, nanos, offset);
    // A line more than a day ahead of the read is from last year: a
    // December line read in January.
    let limit = clock.read_time.saturating_add_secs(SECS_PER_DAY);
    let stamp = match at(this_year) {
        Some(stamp) if stamp <= limit => stamp,
        _ => at(this_year - 1)?,
    };
    Some((stamp, scan.at))
}

struct Scan<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Scan<'_> {
    fn eat(&mut self, byte: u8) -> bool {
        let hit = self.bytes.get(self.at) == Some(&byte);
        if hit {
            self.at += 1;
        }
        hit
    }

    /// Exactly `digits` ASCII digits.
    fn number(&mut self, digits: usize) -> Option<u32> {
        let slice = self.bytes.get(self.at..self.at + digits)?;
        if !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.at += digits;
        Some(slice.iter().fold(0, |n, d| n * 10 + u32::from(d - b'0')))
    }

    fn date(&mut self, separator: u8) -> Option<(i64, u32, u32)> {
        let year = self.number(4)?;
        self.eat(separator).then_some(())?;
        let month = self.number(2)?;
        self.eat(separator).then_some(())?;
        let day = self.number(2)?;
        Some((i64::from(year), month, day))
    }

    /// `HH:MM:SS` with an optional fraction after `.` or `,`; digits past
    /// the ninth are read and dropped.
    fn time(&mut self) -> Option<((u32, u32, u32), i64)> {
        let hour = self.number(2)?;
        self.eat(b':').then_some(())?;
        let minute = self.number(2)?;
        self.eat(b':').then_some(())?;
        let second = self.number(2)?;
        let mut nanos = 0i64;
        let fraction_start = self.at;
        if self.eat(b'.') || self.eat(b',') {
            let mut digits = 0;
            while let Some(d) = self.bytes.get(self.at).filter(|d| d.is_ascii_digit()) {
                if digits < 9 {
                    nanos = nanos * 10 + i64::from(d - b'0');
                }
                digits += 1;
                self.at += 1;
            }
            if digits == 0 {
                self.at = fraction_start;
            }
            for _ in digits..9 {
                nanos *= 10;
            }
        }
        Some(((hour, minute, second), nanos))
    }

    /// `Z`, `+HH:MM`, `+HHMM` or `+HH`, in seconds east of UTC.
    fn offset(&mut self) -> Option<i32> {
        if self.eat(b'Z') || self.eat(b'z') {
            return Some(0);
        }
        let sign = match self.bytes.get(self.at) {
            Some(b'+') => 1,
            Some(b'-') => -1,
            _ => return None,
        };
        let start = self.at;
        self.at += 1;
        let Some(hours) = self.number(2) else {
            self.at = start;
            return None;
        };
        let colon = self.eat(b':');
        let minutes = match self.number(2) {
            Some(minutes) => minutes,
            None if colon => {
                self.at = start;
                return None;
            }
            None => 0,
        };
        if hours > 23 || minutes > 59 {
            self.at = start;
            return None;
        }
        Some(sign * (hours as i32 * 3600 + minutes as i32 * 60))
    }
}

fn to_timestamp(
    (year, month, day): (i64, u32, u32),
    (hour, minute, second): (u32, u32, u32),
    nanos: i64,
    offset_secs: i32,
) -> Option<Timestamp> {
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    // A leap second (`:60`) is kept as the last second of its minute.
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let second = second.min(59);
    let secs = days_from_civil(year, month, day) * SECS_PER_DAY
        + i64::from(hour * 3600 + minute * 60 + second)
        - i64::from(offset_secs);
    secs.checked_mul(NANOS_PER_SEC)?
        .checked_add(nanos)
        .map(Timestamp)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (the well-known
/// era-based conversion).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}
