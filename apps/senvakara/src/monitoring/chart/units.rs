//! What a number on a chart is and how it is written: one scale for a whole axis, so its
//! labels compare at a glance, and a scale of its own for a single value in a read-out.

/// The unit of the values of one chart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Unit {
    /// 0 to 100; a cgroup's CPU can pass 100.
    Percent,
    /// Binary multiples: KiB, MiB, GiB, TiB.
    Bytes,
    BytesPerSec,
    /// Written as ms, s, min or h, whichever fits.
    Millis,
    /// A plain number of things: k, M and G above a thousand.
    #[default]
    Count,
    /// Events per second.
    PerSec,
}

/// The steps of one unit, smallest first: what a value is divided by and what follows it.
fn steps(unit: Unit) -> &'static [(f64, &'static str)] {
    const KI: f64 = 1024.0;
    match unit {
        Unit::Percent => &[(1.0, "%")],
        Unit::Bytes => &[
            (1.0, "B"),
            (KI, "KiB"),
            (KI * KI, "MiB"),
            (KI * KI * KI, "GiB"),
            (KI * KI * KI * KI, "TiB"),
        ],
        Unit::BytesPerSec => &[
            (1.0, "B/s"),
            (KI, "KiB/s"),
            (KI * KI, "MiB/s"),
            (KI * KI * KI, "GiB/s"),
        ],
        Unit::Millis => &[
            (1.0, "ms"),
            (1_000.0, "s"),
            (60_000.0, "min"),
            (3_600_000.0, "h"),
        ],
        Unit::Count => &[(1.0, ""), (1e3, "k"), (1e6, "M"), (1e9, "G")],
        Unit::PerSec => &[(1.0, "/s"), (1e3, "k/s"), (1e6, "M/s")],
    }
}

/// How the values of one axis are written: all of them divided by the same number and followed
/// by the same suffix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Scale {
    divisor: f64,
    suffix: &'static str,
}

impl Scale {
    /// The largest step of `unit` that keeps `magnitude` at 1 or more (the smallest step for
    /// anything below it, zero and NaN included).
    pub(crate) fn for_magnitude(unit: Unit, magnitude: f64) -> Scale {
        let steps = steps(unit);
        let magnitude = magnitude.abs();
        let (divisor, suffix) = steps
            .iter()
            .rev()
            .find(|(divisor, _)| magnitude >= *divisor)
            .unwrap_or(&steps[0]);
        Scale {
            divisor: *divisor,
            suffix,
        }
    }

    /// What one unit of the scale is worth in the chart's own unit (1,048,576 for MiB).
    pub(crate) fn divisor(&self) -> f64 {
        self.divisor
    }

    pub(crate) fn suffix(&self) -> &'static str {
        self.suffix
    }

    /// The digits after the point an axis with this distance between ticks needs, at most 3.
    pub(crate) fn decimals_for(&self, step: f64) -> usize {
        let scaled = (step / self.divisor).abs();
        if scaled <= 0.0 || !scaled.is_finite() {
            return 0;
        }
        // A step of 0.25 needs two digits, 0.5 one, 2 none.
        (0..=3)
            .find(|digits| {
                let shifted = scaled * 10f64.powi(*digits);
                (shifted - shifted.round()).abs() < 1e-6 * shifted.max(1.0)
            })
            .unwrap_or(3) as usize
    }

    /// The number alone, with `decimals` digits after the point.
    pub(crate) fn number(&self, value: f64, decimals: usize) -> String {
        format!("{:.*}", decimals, value / self.divisor)
    }

    /// `value` with its suffix: "1.5 GiB", "75 %", "12" for a count.
    pub(crate) fn format(&self, value: f64, decimals: usize) -> String {
        let number = self.number(value, decimals);
        if self.suffix.is_empty() {
            number
        } else {
            format!("{number} {}", self.suffix)
        }
    }
}

/// One value as a number and its suffix, on the scale that suits it, with three significant
/// digits and no trailing zeros: ("1.5", "GiB"), ("42", "%"), ("no data", "") for NaN.
pub(crate) fn split_value(unit: Unit, value: f64) -> (String, &'static str) {
    if !value.is_finite() {
        return ("no data".into(), "");
    }
    let scale = Scale::for_magnitude(unit, value);
    let scaled = (value / scale.divisor).abs();
    let decimals = if scaled >= 100.0 {
        0
    } else if scaled >= 10.0 {
        1
    } else {
        2
    };
    let mut number = scale.number(value, decimals);
    if number.contains('.') {
        number = number
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string();
    }
    if number == "-0" {
        number = "0".into();
    }
    (number, scale.suffix)
}

/// One value for a read-out: "1.5 GiB", "42 %", "340 ms", "no data" for NaN.
pub(crate) fn format_value(unit: Unit, value: f64) -> String {
    let (number, suffix) = split_value(unit, value);
    if suffix.is_empty() {
        number
    } else {
        format!("{number} {suffix}")
    }
}

/// A length of time in words, with at most two parts: "45 s", "7 min", "3 h 20 min", "2 d 4 h".
pub(crate) fn span_text(span_ms: i64) -> String {
    let seconds = (span_ms.max(0) + 500) / 1000;
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3_600 % 24, seconds / 60 % 60);
    let join = |big: i64, big_word: &str, small: i64, small_word: &str| {
        if small == 0 {
            format!("{big} {big_word}")
        } else {
            format!("{big} {big_word} {small} {small_word}")
        }
    };
    if days > 0 {
        join(days, "d", hours, "h")
    } else if hours > 0 {
        join(hours, "h", minutes, "min")
    } else if minutes > 0 {
        join(minutes, "min", seconds % 60, "s")
    } else {
        format!("{seconds} s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_written_on_the_scale_that_suits_it() {
        let gib = 1024.0 * 1024.0 * 1024.0;
        assert_eq!(format_value(Unit::Bytes, 1.5 * gib), "1.5 GiB");
        assert_eq!(format_value(Unit::Bytes, 512.0), "512 B");
        assert_eq!(format_value(Unit::BytesPerSec, 2.25 * 1024.0), "2.25 KiB/s");
        assert_eq!(format_value(Unit::Percent, 42.0), "42 %");
        assert_eq!(format_value(Unit::Percent, 7.126), "7.13 %");
        assert_eq!(format_value(Unit::Millis, 340.0), "340 ms");
        assert_eq!(format_value(Unit::Millis, 2_500.0), "2.5 s");
        assert_eq!(format_value(Unit::Millis, 90_000.0), "1.5 min");
        assert_eq!(format_value(Unit::Count, 12.0), "12");
        assert_eq!(format_value(Unit::Count, 15_300.0), "15.3 k");
        assert_eq!(format_value(Unit::PerSec, 0.5), "0.5 /s");
        assert_eq!(format_value(Unit::PerSec, 2_000_000.0), "2 M/s");
    }

    #[test]
    fn a_missing_or_negative_value_still_reads_as_a_sentence_part() {
        assert_eq!(format_value(Unit::Bytes, f64::NAN), "no data");
        assert_eq!(format_value(Unit::Count, -1_500.0), "-1.5 k");
        assert_eq!(format_value(Unit::Percent, -0.0001), "0 %");
    }

    #[test]
    fn an_axis_keeps_one_scale_and_one_number_of_decimals() {
        let mib = 1024.0 * 1024.0;
        let scale = Scale::for_magnitude(Unit::Bytes, 800.0 * mib);
        assert_eq!(scale.suffix(), "MiB");
        let decimals = scale.decimals_for(200.0 * mib);
        let labels: Vec<String> = [0.0, 200.0, 400.0, 800.0]
            .iter()
            .map(|value| scale.format(value * mib, decimals))
            .collect();
        assert_eq!(labels, ["0 MiB", "200 MiB", "400 MiB", "800 MiB"]);

        let small = Scale::for_magnitude(Unit::Millis, 2_000.0);
        assert_eq!(small.decimals_for(250.0), 2);
        assert_eq!(small.format(250.0, 2), "0.25 s");
        assert_eq!(small.format(2_000.0, 2), "2.00 s");
    }

    #[test]
    fn a_span_is_said_in_at_most_two_parts() {
        assert_eq!(span_text(45_000), "45 s");
        assert_eq!(span_text(7 * 60_000), "7 min");
        assert_eq!(span_text(90_000), "1 min 30 s");
        assert_eq!(span_text(3 * 3_600_000 + 20 * 60_000), "3 h 20 min");
        assert_eq!(span_text(2 * 86_400_000 + 4 * 3_600_000), "2 d 4 h");
        assert_eq!(span_text(-5), "0 s");
    }
}
