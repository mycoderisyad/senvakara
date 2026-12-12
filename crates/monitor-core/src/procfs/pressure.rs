//! Pressure stall information (`accounting/psi.rst`): `/proc/pressure/*`
//! and the `*.pressure` files of a cgroup share this format.
//!
//! ```text
//! some avg10=0.18 avg60=0.03 avg300=0.00 total=44270504
//! full avg10=0.00 avg60=0.00 avg300=0.00 total=0
//! ```

use serde::{Deserialize, Serialize};

use super::per_sec;

/// One `some` or `full` line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PressureLine {
    /// Share of time stalled, in percent, over the last 10, 60 and 300 s.
    pub avg10: f64,
    pub avg60: f64,
    pub avg300: f64,
    /// Total stall time in microseconds.
    pub total_us: u64,
}

impl PressureLine {
    /// Share of the time between two readings that was stalled, 0 to 100,
    /// from the totals. `None` on a reset or a bad interval.
    pub fn stall_percent(prev: &Self, now: &Self, secs: f64) -> Option<f64> {
        let us_per_sec = per_sec(prev.total_us, now.total_us, secs)?;
        Some((us_per_sec / 10_000.0).clamp(0.0, 100.0))
    }
}

/// One pressure file. `full` is absent for CPU on kernels before 5.13.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Pressure {
    pub some: Option<PressureLine>,
    pub full: Option<PressureLine>,
}

fn line(text: &str) -> Option<(&str, PressureLine)> {
    let mut fields = text.split_whitespace();
    let kind = fields.next()?;
    let mut out = PressureLine::default();
    let mut seen = 0u8;
    for field in fields {
        let (key, value) = field.split_once('=')?;
        let average = || {
            value
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
        };
        // One bit per field, so a repeated field cannot stand in for a
        // missing one.
        seen |= match key {
            "avg10" => {
                out.avg10 = average()?;
                1
            }
            "avg60" => {
                out.avg60 = average()?;
                2
            }
            "avg300" => {
                out.avg300 = average()?;
                4
            }
            "total" => {
                out.total_us = value.parse().ok()?;
                8
            }
            _ => 0,
        };
    }
    (seen == 15).then_some((kind, out))
}

/// Parses a pressure file. A line that is cut short or malformed is
/// dropped, so a half-written file gives `None` for that line.
pub fn parse_pressure(text: &str) -> Pressure {
    let mut pressure = Pressure::default();
    for (kind, values) in text.lines().filter_map(line) {
        match kind {
            "some" => pressure.some = Some(values),
            "full" => pressure.full = Some(values),
            _ => {}
        }
    }
    pressure
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_lines_are_read() {
        let p = parse_pressure(
            "some avg10=0.18 avg60=0.03 avg300=0.00 total=44270504\n\
             full avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
        );
        let some = p.some.unwrap();
        assert_eq!((some.avg10, some.total_us), (0.18, 44270504));
        assert_eq!(p.full.unwrap().total_us, 0);
    }

    #[test]
    fn a_cut_or_odd_line_is_dropped() {
        for text in [
            "",
            "some avg10=0.18 avg60=0.03",
            "some avg10=0.18 avg60=0.03 avg300=0.00 total=",
            "some avg10=NaN avg60=0 avg300=0 total=1",
            "some avg10=500 avg60=0 avg300=0 total=1",
            "some avg10 avg60=0 avg300=0 total=1",
        ] {
            assert_eq!(parse_pressure(text).some, None, "{text}");
        }
    }

    #[test]
    fn the_stall_share_comes_from_the_totals() {
        let a = PressureLine {
            total_us: 1_000_000,
            ..Default::default()
        };
        let b = PressureLine {
            total_us: 1_500_000,
            ..Default::default()
        };
        assert_eq!(PressureLine::stall_percent(&a, &b, 5.0), Some(10.0));
        assert_eq!(PressureLine::stall_percent(&b, &a, 5.0), None);
    }
}
