//! One plot drawn into a pixel buffer: bands, grid, the lines of its series and a threshold.
//! Pure, so the worker thread and the tests call the same function.

use super::axis::{y_axis, YAxis};
use super::columns::{reduce, spans, Grid, Reduced};
use super::raster::Canvas;
use super::units::Unit;
use super::{Series, Style};

/// Everything one plot image is drawn from.
pub(crate) struct Plot<'a> {
    pub(crate) series: &'a [Series],
    /// Which series are drawn, by position; a series beyond the end is drawn.
    pub(crate) shown: &'a [bool],
    /// The columns of the image on the absolute time grid.
    pub(crate) grid: Grid,
    /// The height of the image in pixels.
    pub(crate) height: usize,
    pub(crate) unit: Unit,
    /// The ends of the value axis; `None` fits it to the data inside the image.
    pub(crate) fixed: Option<(f64, f64)>,
    /// Fill under the line; only done when exactly one series is drawn.
    pub(crate) fill: bool,
    /// A value marked across the plot with a dashed line (the limit of an alert rule).
    pub(crate) threshold: Option<f64>,
    /// Stretches of time marked behind the plot (an alert was firing), as start and end.
    pub(crate) bands: &'a [(i64, i64)],
    /// The moments that get a vertical grid line: the labelled ticks of the time axis.
    pub(crate) time_lines: &'a [i64],
    /// Draw the horizontal grid lines too; off for a sparkline.
    pub(crate) grid_lines: bool,
    pub(crate) style: &'a Style,
    /// Image pixels per logical pixel.
    pub(crate) scale: f32,
    /// How many labels the value axis may carry.
    pub(crate) max_ticks: usize,
}

/// The room kept free above and below the plot so a line at either end of the axis is drawn at
/// its full thickness, in logical pixels for a line `line` logical pixels thick. The image
/// keeps the same room times its scale, so the labels Slint draws line up with the grid.
pub(crate) fn pad(line: f32) -> f32 {
    line.max(1.0) / 2.0 + 1.0
}

/// The row of `value` in a plot `height` high: the top of the axis `pad` below the top edge,
/// its bottom `pad` above the bottom edge.
pub(crate) fn row_of(axis: &YAxis, value: f64, height: f32, pad: f32) -> f32 {
    pad + (1.0 - axis.fraction(value) as f32) * (height - 2.0 * pad)
}

/// Draw `plot` into `pixels` (`plot.grid.cols` by `plot.height` RGBA pixels, premultiplied,
/// expected transparent) and return the value axis it was drawn against. A buffer of another
/// size is left untouched; the axis is returned all the same.
pub(crate) fn draw(plot: &Plot, pixels: &mut [u8]) -> YAxis {
    let style = plot.style;
    let line = (style.line * plot.scale).max(1.0);
    let drawn: Vec<(&Series, Reduced)> = plot
        .series
        .iter()
        .enumerate()
        .filter(|(index, _)| plot.shown.get(*index) != Some(&false))
        .map(|(_, series)| {
            let reduced = reduce(&series.points, series.interval_ms, &plot.grid);
            (series, reduced)
        })
        .collect();
    let data = drawn
        .iter()
        .filter_map(|(_, reduced)| reduced.extent())
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
    let axis = y_axis(plot.unit, data, plot.fixed, plot.max_ticks);

    let mut canvas = Canvas::new(pixels, plot.grid.cols, plot.height);
    let (width, height) = (canvas.width(), canvas.height());
    let pad = pad(style.line) * plot.scale;
    let y_of = |value: f64| row_of(&axis, value, height as f32, pad);
    let column_of = |at_ms: i64| plot.grid.x_of(at_ms).floor().clamp(0.0, width as f64) as usize;

    for (from_ms, to_ms) in plot.bands {
        canvas.fill_rect(
            column_of(*from_ms),
            column_of(*to_ms),
            0,
            height,
            style.band,
        );
    }
    if plot.grid_lines {
        for tick in &axis.ticks {
            let row = y_of(tick.value).round();
            if row >= 0.0 {
                canvas.hline(row as usize, style.grid, None);
            }
        }
    }
    for at_ms in plot.time_lines {
        let x = plot.grid.x_of(*at_ms).floor();
        if x >= 0.0 && x < width as f64 {
            canvas.vline(x as usize, style.grid);
        }
    }
    for (series, reduced) in &drawn {
        let colour = style.series[series.colour % style.series.len()];
        let spans = spans(reduced, y_of);
        if plot.fill && drawn.len() == 1 {
            canvas.fill_under(&spans, colour.faded(style.fill_opacity));
        }
        canvas.stroke(&spans, line, colour);
        for (x, y) in &spans.dots {
            canvas.dot(*x, *y, line, colour);
        }
    }
    if let Some(threshold) = plot.threshold {
        let row = y_of(threshold).round();
        if row >= 0.0 && axis.fraction(threshold).is_finite() {
            canvas.hline(
                row as usize,
                style.threshold,
                Some((4.0 * plot.scale).ceil() as usize),
            );
        }
    }
    axis
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitoring::chart::raster::Rgba;

    const WIDTH: usize = 120;
    const HEIGHT: usize = 60;

    fn grid() -> Grid {
        Grid {
            first_col: 0,
            ms_per_px: 1_000.0,
            cols: WIDTH,
        }
    }

    fn series(points: Vec<(i64, f64)>) -> Series {
        Series {
            label: "cpu".into(),
            colour: 0,
            interval_ms: 1_000,
            points,
        }
    }

    fn plot<'a>(series: &'a [Series], style: &'a Style) -> Plot<'a> {
        Plot {
            series,
            shown: &[],
            grid: grid(),
            height: HEIGHT,
            unit: Unit::Percent,
            fixed: Some((0.0, 100.0)),
            fill: false,
            threshold: None,
            bands: &[],
            time_lines: &[],
            grid_lines: false,
            style,
            scale: 1.0,
            max_ticks: 5,
        }
    }

    fn render(plot: &Plot) -> (Vec<u8>, YAxis) {
        let mut pixels = vec![0u8; WIDTH * HEIGHT * 4];
        let axis = draw(plot, &mut pixels);
        (pixels, axis)
    }

    /// The rows of column `x` that carry `colour` at full strength.
    fn rows_of(pixels: &[u8], x: usize, colour: Rgba) -> Vec<usize> {
        (0..HEIGHT)
            .filter(|y| pixels[(y * WIDTH + x) * 4..][..4] == colour.0)
            .collect()
    }

    fn painted(pixels: &[u8], x: usize) -> bool {
        (0..HEIGHT).any(|y| pixels[(y * WIDTH + x) * 4 + 3] != 0)
    }

    #[test]
    fn a_spike_of_one_sample_among_thousands_reaches_the_image_at_full_height() {
        // 40 samples per column; one of 4,800 jumps from 10 % to 100 %.
        let mut points: Vec<(i64, f64)> = (0..4_800).map(|index| (index * 25, 10.0)).collect();
        points[2_417].1 = 100.0;
        let style = Style::for_tests();
        let (pixels, axis) = render(&plot(&[series(points)], &style));
        let column = 2_417 * 25 / 1_000;
        let rows = rows_of(&pixels, column, style.series[0]);
        let top = row_of(&axis, 100.0, HEIGHT as f32, pad(style.line)).round() as usize;
        let foot = row_of(&axis, 10.0, HEIGHT as f32, pad(style.line)).round() as usize;
        assert!(
            rows.contains(&top) && rows.contains(&(foot - 1)),
            "{rows:?}"
        );
        assert!(
            rows.len() >= foot - top,
            "the spike is solid from foot to top"
        );
        assert!(rows_of(&pixels, column + 3, style.series[0]).len() <= 2);
    }

    #[test]
    fn a_gap_in_the_data_is_a_gap_in_the_image() {
        let points: Vec<(i64, f64)> = (0..120)
            .filter(|second| !(40..80).contains(second))
            .map(|second| (second * 1_000, 50.0))
            .collect();
        let style = Style::for_tests();
        let (pixels, _) = render(&plot(&[series(points)], &style));
        assert!(painted(&pixels, 30) && painted(&pixels, 90));
        for column in 42..78 {
            assert!(!painted(&pixels, column), "column {column} has no data");
        }
    }

    #[test]
    fn a_hidden_series_is_not_drawn_and_does_not_stretch_the_axis() {
        let low = series((0..120).map(|second| (second * 1_000, 5.0)).collect());
        let mut high = series((0..120).map(|second| (second * 1_000, 900.0)).collect());
        high.colour = 1;
        let style = Style::for_tests();
        let both = [low, high];
        let mut plot = plot(&both, &style);
        plot.fixed = None;
        plot.unit = Unit::Count;
        let (_, wide) = render(&plot);
        assert!(wide.hi >= 900.0);
        plot.shown = &[true, false];
        let (pixels, narrow) = render(&plot);
        assert!(narrow.hi < 10.0, "{narrow:?}");
        assert!(rows_of(&pixels, 60, style.series[1]).is_empty());
        assert!(painted(&pixels, 60), "the series that is left is drawn");
    }

    #[test]
    fn the_area_under_a_single_series_is_filled_and_under_two_it_is_not() {
        let one = series((0..120).map(|second| (second * 1_000, 50.0)).collect());
        let mut two = one.clone();
        two.colour = 1;
        two.points.iter_mut().for_each(|point| point.1 = 80.0);
        let style = Style::for_tests();
        let single = [one.clone()];
        let mut filled = plot(&single, &style);
        filled.fill = true;
        let (pixels, _) = render(&filled);
        let alpha = |pixels: &[u8]| pixels[((HEIGHT - 3) * WIDTH + 60) * 4 + 3];
        assert!(alpha(&pixels) > 0 && alpha(&pixels) < 255, "a faint fill");

        let pair = [one, two];
        let mut crowded = plot(&pair, &style);
        crowded.fill = true;
        let (pixels, _) = render(&crowded);
        assert_eq!(alpha(&pixels), 0);
    }

    #[test]
    fn grid_threshold_and_firing_band_are_drawn_where_they_belong() {
        let style = Style::for_tests();
        let mut marked = plot(&[], &style);
        marked.grid_lines = true;
        marked.time_lines = &[30_000, 500_000];
        marked.threshold = Some(80.0);
        marked.bands = &[(60_000, 90_000)];
        let (pixels, axis) = render(&marked);
        let at = |x: usize, y: usize| -> [u8; 4] {
            let start = (y * WIDTH + x) * 4;
            [
                pixels[start],
                pixels[start + 1],
                pixels[start + 2],
                pixels[start + 3],
            ]
        };
        let row =
            |value: f64| row_of(&axis, value, HEIGHT as f32, pad(style.line)).round() as usize;
        assert_eq!(
            at(10, row(50.0)),
            style.grid.0,
            "a grid line at the 50 % tick"
        );
        assert_eq!(at(30, 20), style.grid.0, "a grid line at second 30");
        assert_eq!(at(0, row(80.0)), style.threshold.0, "the threshold, dashed");
        assert_ne!(at(5, row(80.0)), style.threshold.0);
        assert_ne!(at(75, 20)[3], 0, "the band between second 60 and 90");
        assert_eq!(at(59, 20)[3], 0);
        assert_eq!(at(91, 20)[3], 0);
    }

    #[test]
    fn a_buffer_of_the_wrong_size_is_left_alone() {
        let style = Style::for_tests();
        let one = [series(vec![(0, 1.0), (1_000, 2.0)])];
        let mut pixels = vec![0u8; 16];
        let axis = draw(&plot(&one, &style), &mut pixels);
        assert!(pixels.iter().all(|byte| *byte == 0));
        assert_eq!((axis.lo, axis.hi), (0.0, 100.0));
    }
}
