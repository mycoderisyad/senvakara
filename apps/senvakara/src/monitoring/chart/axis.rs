//! The value axis of a chart: the range it covers and the round numbers written beside it.

use super::units::{Scale, Unit};

/// One labelled value on the axis.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct YTick {
    pub(crate) value: f64,
    pub(crate) label: String,
}

/// The value axis: its ends and its ticks, lowest first. Every label is on one scale.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct YAxis {
    pub(crate) lo: f64,
    pub(crate) hi: f64,
    pub(crate) ticks: Vec<YTick>,
}

impl YAxis {
    /// Where `value` lies between the ends: 0 at the bottom, 1 at the top, outside for a value
    /// beyond a fixed range.
    pub(crate) fn fraction(&self, value: f64) -> f64 {
        (value - self.lo) / (self.hi - self.lo)
    }
}

/// The smallest of 1, 2, 2.5 and 5 times a power of ten that is at least `raw`.
fn nice_step(raw: f64) -> f64 {
    if raw <= 0.0 || !raw.is_finite() {
        return 1.0;
    }
    let power = 10f64.powf(raw.log10().floor());
    let lead = raw / power;
    let nice = [1.0, 2.0, 2.5, 5.0, 10.0]
        .into_iter()
        .find(|step| lead <= step * (1.0 + 1e-9))
        .unwrap_or(10.0);
    nice * power
}

/// The axis for values between `data` (lowest, highest; `None` when nothing is drawn), with
/// about `max_ticks` labels: at least two, and one more than asked when the data straddles a
/// step at both ends.
///
/// With `fixed` the ends are exactly those (0 to 100 for a percentage). Otherwise they are round
/// numbers around the data: the axis starts at zero when the data is positive and its lowest
/// value is no more than half its highest, so a bar of memory in use is not cut off at its
/// foot, and it hugs the data when all of it sits high (7.5 to 7.8 GiB), so a small movement
/// stays readable. A flat line gets room above and below.
pub(crate) fn y_axis(
    unit: Unit,
    data: Option<(f64, f64)>,
    fixed: Option<(f64, f64)>,
    max_ticks: usize,
) -> YAxis {
    let max_ticks = max_ticks.clamp(2, 12);
    let (mut lo, mut hi) = match (fixed, data) {
        (Some((lo, hi)), _) if hi > lo => (lo, hi),
        (_, Some((lo, hi))) if lo.is_finite() && hi.is_finite() && hi >= lo => (lo, hi),
        _ => (0.0, 1.0),
    };
    let fixed = fixed.is_some_and(|(lo, hi)| hi > lo);
    if !fixed {
        if hi - lo <= hi.abs().max(lo.abs()) * 1e-9 {
            let room = if hi == 0.0 { 1.0 } else { hi.abs() * 0.05 };
            let was_positive = lo >= 0.0;
            lo -= room;
            hi += room;
            if was_positive {
                lo = lo.max(0.0);
            }
        }
        if lo >= 0.0 && lo <= hi * 0.5 {
            lo = 0.0;
        }
    }

    // Round in the unit the labels are written in, so MiB steps are 1, 2, 5 MiB and not bytes.
    let scale = Scale::for_magnitude(unit, hi.abs().max(lo.abs()));
    let unit_size = scale.divisor();
    let step = nice_step((hi - lo) / unit_size / (max_ticks - 1) as f64) * unit_size;
    if !fixed {
        lo = (lo / step + 1e-9).floor() * step;
        hi = (hi / step - 1e-9).ceil() * step;
    }
    let decimals = scale.decimals_for(step);
    let first = (lo / step - 1e-9).ceil() as i64;
    let last = (hi / step + 1e-9).floor() as i64;
    let ticks = (first..=last)
        .map(|index| {
            let value = index as f64 * step;
            YTick {
                value,
                label: scale.format(value, decimals),
            }
        })
        .collect();
    YAxis { lo, hi, ticks }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(axis: &YAxis) -> Vec<&str> {
        axis.ticks.iter().map(|tick| tick.label.as_str()).collect()
    }

    #[test]
    fn a_percentage_with_a_fixed_range_runs_from_0_to_100() {
        let axis = y_axis(Unit::Percent, Some((12.0, 61.0)), Some((0.0, 100.0)), 5);
        assert_eq!((axis.lo, axis.hi), (0.0, 100.0));
        assert_eq!(labels(&axis), ["0 %", "25 %", "50 %", "75 %", "100 %"]);
        assert_eq!(axis.fraction(50.0), 0.5);
    }

    #[test]
    fn positive_data_that_reaches_low_starts_at_zero_with_round_ticks() {
        let axis = y_axis(Unit::Count, Some((3.0, 47.0)), None, 6);
        assert_eq!((axis.lo, axis.hi), (0.0, 50.0));
        assert_eq!(labels(&axis), ["0", "10", "20", "30", "40", "50"]);
    }

    #[test]
    fn data_that_sits_high_is_not_flattened_by_a_zero_base() {
        let gib = 1024.0 * 1024.0 * 1024.0;
        let axis = y_axis(Unit::Bytes, Some((7.52 * gib, 7.79 * gib)), None, 5);
        assert!(axis.lo > 7.0 * gib && axis.lo <= 7.52 * gib, "{axis:?}");
        assert!(axis.hi >= 7.79 * gib && axis.hi < 8.0 * gib, "{axis:?}");
        assert!(axis.ticks.iter().all(|tick| tick.label.ends_with(" GiB")));
        assert_eq!(axis.ticks[0].label, "7.5 GiB");
    }

    #[test]
    fn a_flat_line_and_an_empty_chart_still_get_an_axis() {
        let flat = y_axis(Unit::Count, Some((4.0, 4.0)), None, 5);
        assert!(flat.lo < 4.0 && flat.hi > 4.0 && flat.ticks.len() >= 2);
        let zero = y_axis(Unit::Count, Some((0.0, 0.0)), None, 5);
        assert_eq!((zero.lo, zero.hi), (0.0, 1.0));
        let empty = y_axis(Unit::BytesPerSec, None, None, 5);
        assert_eq!((empty.lo, empty.hi), (0.0, 1.0));
        assert!(empty.ticks.len() >= 2);
        let nan = y_axis(Unit::Count, Some((f64::NAN, f64::NAN)), None, 5);
        assert_eq!((nan.lo, nan.hi), (0.0, 1.0));
    }

    #[test]
    fn the_number_of_ticks_stays_within_what_was_asked() {
        for max in 2..=10 {
            for (lo, hi) in [(0.0, 1.0), (0.0, 97.3), (130.0, 9_400.0), (-40.0, 12.0)] {
                let axis = y_axis(Unit::Count, Some((lo, hi)), None, max);
                assert!(
                    (2..=max + 1).contains(&axis.ticks.len()),
                    "{max} ticks asked for {lo}..{hi}: {:?}",
                    labels(&axis)
                );
                assert!(axis.lo <= lo && axis.hi >= hi);
            }
        }
    }

    #[test]
    fn bytes_get_steps_that_are_round_in_their_own_scale() {
        let mib = 1024.0 * 1024.0;
        let axis = y_axis(Unit::Bytes, Some((10.0 * mib, 730.0 * mib)), None, 5);
        assert_eq!(
            labels(&axis),
            ["0 MiB", "200 MiB", "400 MiB", "600 MiB", "800 MiB"]
        );
    }
}
