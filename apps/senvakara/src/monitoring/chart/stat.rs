//! The stat tile: the latest value of one series as a big number, how it moved over the time
//! range, and a sparkline of that range.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::StatView;

use super::columns::Grid;
use super::plot::{draw, Plot};
use super::units::{format_value, split_value, Unit};
use super::{Series, Style};

/// The numbers of a stat tile.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stat {
    /// The latest value, without its unit: "1.5".
    pub(crate) number: String,
    /// The unit of that number: "GiB".
    pub(crate) unit: &'static str,
    /// How the value moved from the start of the range to its end: "+1.2 GiB", "-3 %",
    /// "no change"; empty with fewer than two samples.
    pub(crate) delta: String,
}

/// The stat of `series` between `from_ms` and `to_ms`; `None` when it has no sample there.
pub(crate) fn stat(unit: Unit, series: &Series, from_ms: i64, to_ms: i64) -> Option<Stat> {
    let mut inside = series
        .points
        .iter()
        .filter(|(at_ms, value)| (from_ms..=to_ms).contains(at_ms) && !value.is_nan());
    let first = inside.next()?;
    let last = inside.next_back();
    let (number, suffix) = split_value(unit, last.unwrap_or(first).1);
    let delta = match last {
        None => String::new(),
        Some(last) => {
            let change = last.1 - first.1;
            let text = format_value(unit, change.abs());
            if text == format_value(unit, 0.0) {
                "no change".to_string()
            } else if change > 0.0 {
                format!("+{text}")
            } else {
                format!("-{text}")
            }
        }
    };
    Some(Stat {
        number,
        unit: suffix,
        delta,
    })
}

/// Whether the move `delta` is welcome, given what a rise means: "good", "bad" or "".
fn delta_tone(delta: &str, rise: &str) -> &'static str {
    match (delta.chars().next(), rise) {
        (Some('+'), "good") | (Some('-'), "bad") => "good",
        (Some('+'), "bad") | (Some('-'), "good") => "bad",
        _ => "",
    }
}

/// The sparkline of `series` between `from_ms` and `to_ms` as `width` by `height` premultiplied
/// RGBA pixels: its line over a faint fill, no grid and no labels. `scale` is image pixels per
/// logical pixel. Small enough (a tile is about 100 by 32 logical pixels) to draw where it is
/// called, on the UI thread.
pub(crate) fn sparkline(
    series: &Series,
    from_ms: i64,
    to_ms: i64,
    (width, height): (usize, usize),
    scale: f32,
    style: &Style,
) -> Vec<u8> {
    let mut pixels = vec![0u8; width * height * 4];
    if width == 0 || height == 0 || to_ms <= from_ms {
        return pixels;
    }
    let ms_per_px = (to_ms - from_ms) as f64 / width as f64;
    let plot = Plot {
        series: std::slice::from_ref(series),
        shown: &[],
        grid: Grid {
            first_col: (from_ms as f64 / ms_per_px).floor() as i64,
            ms_per_px,
            cols: width,
        },
        height,
        unit: Unit::Count,
        fixed: None,
        fill: true,
        threshold: None,
        bands: &[],
        time_lines: &[],
        grid_lines: false,
        style,
        scale,
        max_ticks: 2,
    };
    draw(&plot, &mut pixels);
    pixels
}

/// The view model of a `StatTile`: `label` over the latest value of `series` in the range,
/// with its sparkline at the theme's size for a window at `scale`.
///
/// `rise` says what a rise of this value means: "" (neither), "good" or "bad". The tile gets the
/// tone of the move that happened (a fall of something whose rise is bad is good) and shows
/// the sign in the text either way.
pub(crate) fn stat_view(
    label: &str,
    unit: Unit,
    series: &Series,
    (from_ms, to_ms): (i64, i64),
    rise: &str,
    style: &Style,
    scale: f32,
) -> StatView {
    let Some(stat) = stat(unit, series, from_ms, to_ms) else {
        return StatView {
            label: label.into(),
            empty: "No data in this time range.".into(),
            ..StatView::default()
        };
    };
    let size = (
        (style.spark.0 * scale).round().max(1.0) as usize,
        (style.spark.1 * scale).round().max(1.0) as usize,
    );
    let pixels = sparkline(series, from_ms, to_ms, size, scale, style);
    let buffer =
        SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&pixels, size.0 as u32, size.1 as u32);
    StatView {
        label: label.into(),
        value: stat.number.into(),
        unit: stat.unit.into(),
        delta: stat.delta.as_str().into(),
        tone: delta_tone(&stat.delta, rise).into(),
        spark: Image::from_rgba8_premultiplied(buffer),
        empty: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(values: &[f64]) -> Series {
        Series {
            label: "memory".into(),
            colour: 2,
            interval_ms: 1_000,
            points: values
                .iter()
                .enumerate()
                .map(|(index, value)| (index as i64 * 1_000, *value))
                .collect(),
        }
    }

    #[test]
    fn the_stat_is_the_latest_value_and_its_move_over_the_range() {
        let gib = 1024.0 * 1024.0 * 1024.0;
        let rising = series(&[1.0 * gib, 1.5 * gib, f64::NAN, 2.25 * gib]);
        let stat = stat(Unit::Bytes, &rising, 0, 10_000).expect("samples in range");
        assert_eq!((stat.number.as_str(), stat.unit), ("2.25", "GiB"));
        assert_eq!(stat.delta, "+1.25 GiB");

        let falling = series(&[40.0, 37.0]);
        let down = super::stat(Unit::Percent, &falling, 0, 10_000).expect("samples");
        assert_eq!(down.delta, "-3 %");
        let flat = series(&[40.0, 41.0, 40.0]);
        let same = super::stat(Unit::Percent, &flat, 0, 10_000).expect("samples");
        assert_eq!(same.delta, "no change");
    }

    #[test]
    fn only_samples_inside_the_range_count() {
        let values = series(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        let middle = stat(Unit::Count, &values, 1_000, 3_000).expect("three samples");
        assert_eq!((middle.number.as_str(), middle.delta.as_str()), ("4", "+2"));
        let single = stat(Unit::Count, &values, 4_000, 9_000).expect("one sample");
        assert_eq!((single.number.as_str(), single.delta.as_str()), ("5", ""));
        assert_eq!(stat(Unit::Count, &values, 60_000, 90_000), None);
        assert_eq!(stat(Unit::Count, &series(&[f64::NAN]), 0, 1_000), None);
    }

    #[test]
    fn the_sparkline_has_the_size_asked_and_carries_the_line() {
        let style = Style::for_tests();
        let wave: Vec<f64> = (0..200).map(|index| f64::from(index % 20)).collect();
        let pixels = sparkline(&series(&wave), 0, 200_000, (96, 32), 1.0, &style);
        assert_eq!(pixels.len(), 96 * 32 * 4);
        let [red, green, blue, _] = style.series[2].0;
        let solid = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| **pixel == [red, green, blue, 255])
            .count();
        assert!(solid > 96, "{solid} pixels of line");
        assert!(sparkline(&series(&wave), 5, 5, (96, 32), 1.0, &style)
            .iter()
            .all(|byte| *byte == 0));
    }

    #[test]
    fn a_tile_without_data_says_so_instead_of_showing_a_number() {
        let style = Style::for_tests();
        let empty = stat_view(
            "Memory",
            Unit::Bytes,
            &series(&[]),
            (0, 1_000),
            "",
            &style,
            1.0,
        );
        assert_eq!(empty.empty, "No data in this time range.");
        assert_eq!(empty.value, "");

        let full = stat_view(
            "Load",
            Unit::Count,
            &series(&[1.0, 3.0]),
            (0, 5_000),
            "bad",
            &style,
            1.5,
        );
        assert_eq!((full.value.as_str(), full.delta.as_str()), ("3", "+2"));
        assert_eq!(full.tone, "bad", "a load that rose");
        assert_eq!(delta_tone("-3 %", "bad"), "good", "a fall of something bad");
        assert_eq!(delta_tone("no change", "bad"), "");
        assert_eq!(delta_tone("+3 %", ""), "");
        let size = full.spark.size();
        assert_eq!((size.width, size.height), (144, 48));
    }
}
