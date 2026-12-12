//! The hover read-out: what each series measured at the moment under the pointer.

use super::columns::{interval_of, GAP_INTERVALS};
use super::units::{format_value, Unit};
use super::Series;

/// The sample of `series` nearest to `at_ms`, as time and value. `None` when the series has
/// no sample within half a gap of that moment (1.25 sample intervals), that is when the
/// pointer is over a gap, before the first sample or after the last, or on a NaN.
pub(crate) fn sample_at(series: &Series, at_ms: i64) -> Option<(i64, f64)> {
    let points = &series.points;
    let after = points.partition_point(|(sample_ms, _)| *sample_ms < at_ms);
    let nearest = [after.checked_sub(1), Some(after)]
        .into_iter()
        .flatten()
        .filter_map(|index| points.get(index))
        .min_by_key(|(sample_ms, _)| (sample_ms - at_ms).abs())?;
    let interval = if series.interval_ms > 0 {
        series.interval_ms
    } else {
        interval_of(points)
    };
    let reach = (interval as f64 * GAP_INTERVALS / 2.0) as i64;
    ((nearest.0 - at_ms).abs() <= reach && !nearest.1.is_nan()).then_some(*nearest)
}

/// What the read-out says for `series` at `at_ms`: the value with its unit, or "no data".
pub(crate) fn value_text(series: &Series, unit: Unit, at_ms: i64) -> String {
    sample_at(series, at_ms).map_or_else(
        || "no data".to_string(),
        |(_, value)| format_value(unit, value),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series() -> Series {
        Series {
            label: "memory".into(),
            colour: 0,
            interval_ms: 15_000,
            points: vec![
                (0, 10.0),
                (15_000, 20.0),
                (30_000, f64::NAN),
                (45_000, 40.0),
                (300_000, 50.0),
            ],
        }
    }

    #[test]
    fn the_read_out_is_the_nearest_sample() {
        let series = series();
        assert_eq!(sample_at(&series, 6_000), Some((0, 10.0)));
        assert_eq!(sample_at(&series, 9_000), Some((15_000, 20.0)));
        assert_eq!(sample_at(&series, 15_000), Some((15_000, 20.0)));
        assert_eq!(value_text(&series, Unit::Percent, 16_000), "20 %");
    }

    #[test]
    fn over_a_gap_before_the_start_and_after_the_end_there_is_no_value() {
        let series = series();
        assert_eq!(sample_at(&series, 150_000), None, "in the gap");
        assert_eq!(sample_at(&series, -60_000), None, "before the first sample");
        assert_eq!(sample_at(&series, 400_000), None, "after the last sample");
        assert_eq!(sample_at(&series, 31_000), None, "on a missing sample");
        assert_eq!(value_text(&series, Unit::Percent, 150_000), "no data");
        assert_eq!(sample_at(&series, 290_000), Some((300_000, 50.0)));
    }

    #[test]
    fn an_empty_series_has_nothing_to_say() {
        assert_eq!(sample_at(&Series::default(), 0), None);
    }
}
