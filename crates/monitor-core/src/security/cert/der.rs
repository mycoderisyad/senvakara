//! Reads the `notAfter` time of an X.509 certificate (RFC 5280 §4.1).
//!
//! No crate in the workspace lock reads certificate fields (`x509-parser`
//! and `rcgen` are absent, `rustls-webpki` keeps validity private), so this
//! is a minimal DER walk of our own: `Certificate` → `tbsCertificate` →
//! skip the optional `[0] version`, `serialNumber`, `signature` and
//! `issuer` → `validity` → its second element. Every length is checked
//! against the bytes that are left, nothing is allocated, and the walk
//! goes through at most six elements, so hostile input costs nothing.

/// Unix seconds of the certificate's `notAfter`, or `None` when `der` is
/// not a certificate this walk understands.
pub fn cert_not_after(der: &[u8]) -> Option<i64> {
    let (certificate, _) = element(der, SEQUENCE)?;
    let (tbs, _) = element(certificate, SEQUENCE)?;
    let mut rest = tbs;
    if rest.first() == Some(&VERSION) {
        rest = element(rest, VERSION)?.1;
    }
    for tag in [INTEGER, SEQUENCE, SEQUENCE] {
        rest = element(rest, tag)?.1;
    }
    let (validity, _) = element(rest, SEQUENCE)?;
    let (_, after_not_before) = any_element(validity)?;
    let (tag, value, _) = tagged(after_not_before)?;
    match tag {
        UTC_TIME => utc_time(value),
        GENERALIZED_TIME => generalized_time(value),
        _ => None,
    }
}

const SEQUENCE: u8 = 0x30;
const INTEGER: u8 = 0x02;
/// `[0] EXPLICIT`, constructed.
const VERSION: u8 = 0xa0;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;

/// The value of the element at the start of `input` if its tag is `tag`,
/// and the bytes after it.
fn element(input: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (found, value, rest) = tagged(input)?;
    (found == tag).then_some((value, rest))
}

fn any_element(input: &[u8]) -> Option<(&[u8], &[u8])> {
    tagged(input).map(|(_, value, rest)| (value, rest))
}

/// Tag, value and rest of the element at the start of `input`. Only
/// single-byte tags and definite lengths of up to four bytes, as DER has
/// in certificates.
fn tagged(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    if tag & 0x1f == 0x1f {
        return None;
    }
    let (&first, mut rest) = rest.split_first()?;
    let length = if first < 0x80 {
        usize::from(first)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let (bytes, after) = rest.split_at_checked(count)?;
        rest = after;
        bytes
            .iter()
            .fold(0usize, |length, &b| (length << 8) | usize::from(b))
    };
    let (value, after) = rest.split_at_checked(length)?;
    Some((tag, value, after))
}

/// `YYMMDDHHMMSSZ`; years 50 to 99 are 19xx (RFC 5280 §4.1.2.5.1).
fn utc_time(value: &[u8]) -> Option<i64> {
    let digits = value.strip_suffix(b"Z")?;
    if digits.len() != 12 {
        return None;
    }
    let yy = number(digits.get(..2)?)?;
    let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
    civil(year, digits.get(2..)?)
}

/// `YYYYMMDDHHMMSSZ` (RFC 5280 §4.1.2.5.2: no fractions in certificates).
fn generalized_time(value: &[u8]) -> Option<i64> {
    let digits = value.strip_suffix(b"Z")?;
    if digits.len() != 14 {
        return None;
    }
    civil(number(digits.get(..4)?)?, digits.get(4..)?)
}

/// Unix seconds of `year` and `MMDDHHMMSS`.
fn civil(year: i64, rest: &[u8]) -> Option<i64> {
    let part = |at: usize| rest.get(at..at + 2).and_then(number);
    let (month, day) = (part(0)?, part(2)?);
    let (hour, minute, second) = (part(4)?, part(6)?, part(8)?);
    let valid = (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour < 24
        && minute < 60
        && second < 61;
    valid.then(|| days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

fn number(digits: &[u8]) -> Option<i64> {
    digits.iter().try_fold(0i64, |n, &d| {
        d.is_ascii_digit().then(|| n * 10 + i64::from(d - b'0'))
    })
}

/// Days from 1970-01-01 to a date of the proleptic Gregorian calendar
/// (H. Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `YYYY-MM-DD` of Unix seconds in UTC (the inverse of `days_from_civil`).
pub fn utc_date(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A certificate skeleton with the fields the walk passes over, in DER.
    fn skeleton(version: bool, after: &[u8]) -> Vec<u8> {
        let wrap = |tag: u8, body: &[u8]| {
            let mut out = vec![tag];
            if body.len() < 0x80 {
                out.push(body.len() as u8);
            } else {
                out.extend([0x82, (body.len() >> 8) as u8, body.len() as u8]);
            }
            out.extend_from_slice(body);
            out
        };
        let mut tbs = Vec::new();
        if version {
            tbs.extend(wrap(VERSION, &[0x02, 0x01, 0x02]));
        }
        tbs.extend(wrap(INTEGER, &[0x01]));
        tbs.extend(wrap(SEQUENCE, &[0x06, 0x03, 0x2b, 0x65, 0x70]));
        tbs.extend(wrap(SEQUENCE, &[0x31, 0x00]));
        let mut validity = wrap(UTC_TIME, b"200101000000Z");
        validity.extend_from_slice(after);
        tbs.extend(wrap(SEQUENCE, &validity));
        tbs.extend(wrap(SEQUENCE, &[0x31, 0x00]));
        // Pad with a large element so the long length form is exercised.
        tbs.extend(wrap(0x04, &[0u8; 300]));
        wrap(SEQUENCE, &wrap(SEQUENCE, &tbs))
    }

    #[test]
    fn not_after_is_read_from_utc_and_generalized_time() {
        let utc = skeleton(
            true,
            &[
                UTC_TIME, 13, b'3', b'0', b'0', b'6', b'1', b'5', b'1', b'2', b'0', b'0', b'0',
                b'0', b'Z',
            ],
        );
        assert_eq!(cert_not_after(&utc), Some(1_907_755_200));
        assert_eq!(utc_date(1_907_755_200), "2030-06-15");
        let mut generalized = vec![GENERALIZED_TIME, 15];
        generalized.extend_from_slice(b"20991231235959Z");
        let cert = skeleton(false, &generalized);
        let at = cert_not_after(&cert).unwrap();
        assert_eq!(utc_date(at), "2099-12-31");
        assert_eq!(at % 86_400, 86_399);
        let old = skeleton(
            true,
            &[
                UTC_TIME, 13, b'9', b'9', b'0', b'1', b'0', b'1', b'0', b'0', b'0', b'0', b'0',
                b'0', b'Z',
            ],
        );
        assert_eq!(
            cert_not_after(&old).map(utc_date).as_deref(),
            Some("1999-01-01")
        );
    }

    #[test]
    fn truncated_or_malformed_certificates_give_nothing() {
        let mut generalized = vec![GENERALIZED_TIME, 15];
        generalized.extend_from_slice(b"20991231235959Z");
        let cert = skeleton(true, &generalized);
        for end in 0..cert.len() {
            assert_eq!(cert_not_after(&cert[..end]), None, "cut at {end}");
        }
        let mut bad_month = vec![GENERALIZED_TIME, 15];
        bad_month.extend_from_slice(b"20991331235959Z");
        assert_eq!(cert_not_after(&skeleton(true, &bad_month)), None);
        assert_eq!(cert_not_after(&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff]), None);
        assert_eq!(cert_not_after(&[0x30, 0x85, 1, 1, 1, 1, 1]), None);
        assert_eq!(cert_not_after(b""), None);
    }

    #[test]
    fn dates_and_days_agree_both_ways() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        for days in [-1, 0, 59, 10_957, 11_016, 20_000, 47_482] {
            let text = utc_date(days * 86_400);
            let parts: Vec<i64> = text.split('-').map(|p| p.parse().unwrap()).collect();
            assert_eq!(
                days_from_civil(parts[0], parts[1], parts[2]),
                days,
                "{text}"
            );
        }
    }
}
