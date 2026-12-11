//! Down-sampling: a series reduced to what each pixel column of the plot can show, and from
//! that the vertical stretch of pixels the line covers in every column (MON-SPIKE-05).
//!
//! A column keeps the first, lowest, highest and last sample that falls into it, so a spike of
//! one sample is drawn at full height however many samples share its column, and the cost of
//! drawing depends on the width of the plot, not on the number of samples.

/// A gap is more than this many sample intervals without a sample: the line stops there and
/// starts again at the next sample. A NaN sample is a gap as well.
pub(crate) const GAP_INTERVALS: f64 = 2.5;

/// The pixel columns of one image on a time grid that does not depend on the view: column `n`
/// holds the samples from `n * ms_per_px` up to the next column. An image drawn for one view
/// and moved sideways is therefore the same as one drawn afresh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Grid {
    /// The absolute number of the image's first column.
    pub(crate) first_col: i64,
    pub(crate) ms_per_px: f64,
    pub(crate) cols: usize,
}

impl Grid {
    /// Where `at_ms` lies in the image, in columns from its left edge (not rounded).
    pub(crate) fn x_of(&self, at_ms: i64) -> f64 {
        at_ms as f64 / self.ms_per_px - self.first_col as f64
    }

    /// The moment of the image's left edge.
    pub(crate) fn start_ms(&self) -> f64 {
        self.first_col as f64 * self.ms_per_px
    }

    /// The moment of the image's right edge.
    pub(crate) fn end_ms(&self) -> f64 {
        (self.first_col + self.cols as i64) as f64 * self.ms_per_px
    }
}

/// What one pixel column holds of a series.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Column {
    /// Where the first and the last sample lie, in columns from the image's left edge.
    pub(crate) x_first: f32,
    pub(crate) x_last: f32,
    pub(crate) t_first: i64,
    pub(crate) t_last: i64,
    pub(crate) first: f64,
    pub(crate) last: f64,
    pub(crate) min: f64,
    pub(crate) max: f64,
    /// A NaN sample came between the column before and this one.
    pub(crate) broken: bool,
}

impl Column {
    fn start(x: f32, at_ms: i64, value: f64, broken: bool) -> Column {
        Column {
            x_first: x,
            x_last: x,
            t_first: at_ms,
            t_last: at_ms,
            first: value,
            last: value,
            min: value,
            max: value,
            broken,
        }
    }

    fn add(&mut self, x: f32, at_ms: i64, value: f64) {
        self.x_last = x;
        self.t_last = at_ms;
        self.last = value;
        self.min = self.min.min(value);
        self.max = self.max.max(value);
    }
}

/// A series reduced to the columns of one image.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reduced {
    /// One entry per column of the image; `None` where no sample falls.
    pub(crate) cols: Vec<Option<Column>>,
    /// The nearest sample left of the image and the nearest right of it, so a line that enters
    /// or leaves the image is drawn up to its edge.
    pub(crate) before: Option<Column>,
    pub(crate) after: Option<Column>,
    /// The longest time between two samples the line still crosses.
    pub(crate) gap_ms: i64,
}

impl Reduced {
    /// The lowest and the highest value inside the image; `None` when it holds no sample.
    pub(crate) fn extent(&self) -> Option<(f64, f64)> {
        self.cols.iter().flatten().fold(None, |extent, column| {
            let (lo, hi) = extent.unwrap_or((column.min, column.max));
            Some((lo.min(column.min), hi.max(column.max)))
        })
    }
}

/// The usual time between two samples of `points`, for a series whose source did not say: the
/// median of its first distances. 0 for fewer than two samples.
pub(crate) fn interval_of(points: &[(i64, f64)]) -> i64 {
    let mut steps: Vec<i64> = points
        .windows(2)
        .take(64)
        .map(|pair| pair[1].0 - pair[0].0)
        .filter(|step| *step > 0)
        .collect();
    steps.sort_unstable();
    steps.get(steps.len() / 2).copied().unwrap_or(0)
}

/// Reduce `points` (time in Unix milliseconds and value, sorted by time) to the columns of
/// `grid`. `interval_ms` is the series' sample interval; 0 or less means "work it out".
pub(crate) fn reduce(points: &[(i64, f64)], interval_ms: i64, grid: &Grid) -> Reduced {
    let interval = if interval_ms > 0 {
        interval_ms
    } else {
        interval_of(points)
    };
    let mut reduced = Reduced {
        cols: vec![None; grid.cols],
        before: None,
        after: None,
        gap_ms: (interval as f64 * GAP_INTERVALS) as i64,
    };
    let (from_ms, to_ms) = (grid.start_ms(), grid.end_ms());
    let start = points.partition_point(|(at_ms, _)| (*at_ms as f64) < from_ms);
    // The nearest real sample before the image; a NaN on the way to it is a break.
    let mut broken = false;
    if let Some((at_ms, value)) = points[..start].last() {
        if value.is_nan() {
            broken = true;
        } else {
            let x = grid.x_of(*at_ms) as f32;
            reduced.before = Some(Column::start(x, *at_ms, *value, false));
        }
    }
    for (at_ms, value) in &points[start..] {
        if value.is_nan() {
            broken = true;
            continue;
        }
        let x = grid.x_of(*at_ms);
        if (*at_ms as f64) >= to_ms {
            reduced.after = Some(Column::start(x as f32, *at_ms, *value, broken));
            break;
        }
        let index = (x.floor().max(0.0) as usize).min(grid.cols.saturating_sub(1));
        match reduced.cols.get_mut(index) {
            Some(Some(column)) => column.add(x as f32, *at_ms, *value),
            Some(slot) => *slot = Some(Column::start(x as f32, *at_ms, *value, broken)),
            None => break,
        }
        broken = false;
    }
    reduced
}

/// The pixels the line of one series covers, as one vertical stretch per column.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Spans {
    /// The top and the bottom of the stretch in each column, in pixels from the top of the
    /// image; NaN in both where the line does not pass.
    pub(crate) top: Vec<f32>,
    pub(crate) bottom: Vec<f32>,
    /// Samples with a gap on both sides, drawn as a dot: column and pixel row.
    pub(crate) dots: Vec<(f32, f32)>,
}

impl Spans {
    fn include(&mut self, column: usize, a: f32, b: f32) {
        let (top, bottom) = (a.min(b), a.max(b));
        if self.top[column].is_nan() {
            self.top[column] = top;
            self.bottom[column] = bottom;
        } else {
            self.top[column] = self.top[column].min(top);
            self.bottom[column] = self.bottom[column].max(bottom);
        }
    }

    /// The straight piece from one sample to the next, cut into the columns it crosses.
    fn connect(&mut self, from: (f32, f32), to: (f32, f32)) {
        let ((x0, y0), (x1, y1)) = (from, to);
        if x1 <= x0 || self.top.is_empty() {
            return;
        }
        let last = self.top.len() - 1;
        let first_col = x0.floor().max(0.0) as usize;
        let last_col = (x1.floor().max(0.0) as usize).min(last);
        let y_at = |x: f32| y0 + (y1 - y0) * (x - x0) / (x1 - x0);
        for column in first_col..=last_col {
            let left = x0.max(column as f32);
            let right = x1.min(column as f32 + 1.0);
            if right >= left {
                self.include(column, y_at(left), y_at(right));
            }
        }
    }
}

/// The stretch of pixels per column for `reduced`, with `y_of` mapping a value to a pixel row.
/// Two neighbouring samples are joined unless a gap lies between them ([`GAP_INTERVALS`]).
pub(crate) fn spans(reduced: &Reduced, y_of: impl Fn(f64) -> f32) -> Spans {
    let width = reduced.cols.len();
    let mut out = Spans {
        top: vec![f32::NAN; width],
        bottom: vec![f32::NAN; width],
        dots: Vec::new(),
    };
    let inside = reduced.cols.iter().flatten();
    let nodes: Vec<&Column> = (reduced.before.iter())
        .chain(inside)
        .chain(reduced.after.iter())
        .collect();
    let joined = |a: &Column, b: &Column| !b.broken && b.t_first - a.t_last <= reduced.gap_ms;
    for (index, node) in nodes.iter().enumerate() {
        let to_previous = index > 0 && joined(nodes[index - 1], node);
        let to_next = index + 1 < nodes.len() && joined(node, nodes[index + 1]);
        let visible = node.x_first >= 0.0 && (node.x_first as usize) < width;
        if visible {
            let column = node.x_first as usize;
            out.include(column, y_of(node.max), y_of(node.min));
            if !to_previous && !to_next {
                out.dots.push((column as f32 + 0.5, y_of(node.last)));
            }
        }
        if to_next {
            let next = nodes[index + 1];
            out.connect(
                (node.x_last, y_of(node.last)),
                (next.x_first, y_of(next.first)),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 100 columns of one second each, starting at second 1,000.
    fn grid() -> Grid {
        Grid {
            first_col: 1_000,
            ms_per_px: 1_000.0,
            cols: 100,
        }
    }

    /// Samples every `step_ms` from the grid's left edge for `count` samples, all `value`.
    fn steady(step_ms: i64, count: i64, value: f64) -> Vec<(i64, f64)> {
        (0..count)
            .map(|index| (1_000_000 + index * step_ms, value))
            .collect()
    }

    fn row(value: f64) -> f32 {
        100.0 - value as f32
    }

    #[test]
    fn a_spike_of_one_sample_keeps_its_full_height_in_its_column() {
        // Ten samples per column; one of 1,000 is 95 and the rest 10.
        let mut points = steady(100, 1_000, 10.0);
        points[437].1 = 95.0;
        let reduced = reduce(&points, 100, &grid());
        let column = reduced.cols[43].expect("the spike's column");
        assert_eq!((column.min, column.max), (10.0, 95.0));
        assert_eq!(reduced.extent(), Some((10.0, 95.0)));
        let quiet = reduced.cols[42].expect("its neighbour");
        assert_eq!((quiet.min, quiet.max), (10.0, 10.0));

        let spans = spans(&reduced, row);
        assert_eq!((spans.top[43], spans.bottom[43]), (5.0, 90.0));
        assert_eq!((spans.top[42], spans.bottom[42]), (90.0, 90.0));
    }

    #[test]
    fn a_gap_is_left_open_and_the_line_goes_on_after_it() {
        // One sample per second, none from second 30 to 59 of the image.
        let points: Vec<(i64, f64)> = steady(1_000, 100, 50.0)
            .into_iter()
            .filter(|(at_ms, _)| !(1_030_000..1_060_000).contains(at_ms))
            .collect();
        let spans = spans(&reduce(&points, 1_000, &grid()), row);
        assert!(!spans.top[29].is_nan() && !spans.top[60].is_nan());
        for (offset, top) in spans.top[30..60].iter().enumerate() {
            assert!(top.is_nan(), "column {} is in the gap", 30 + offset);
        }
        assert!(spans.dots.is_empty());
    }

    #[test]
    fn two_and_a_half_intervals_is_where_a_pause_becomes_a_gap() {
        let near = [(1_010_000, 20.0), (1_012_500, 20.0)];
        let joined = spans(&reduce(&near, 1_000, &grid()), row);
        assert!(!joined.top[11].is_nan(), "2.5 intervals are still joined");

        let far = [(1_010_000, 20.0), (1_012_600, 20.0)];
        let open = spans(&reduce(&far, 1_000, &grid()), row);
        assert!(open.top[11].is_nan(), "more than 2.5 intervals are a gap");
        assert_eq!(open.dots.len(), 2, "two lone samples are two dots");
    }

    #[test]
    fn a_nan_sample_breaks_the_line_even_between_close_neighbours() {
        let points = [(1_010_000, 20.0), (1_011_000, f64::NAN), (1_012_000, 20.0)];
        let spans = spans(&reduce(&points, 1_000, &grid()), row);
        assert!(spans.top[11].is_nan());
        assert_eq!(spans.dots.len(), 2);
    }

    #[test]
    fn samples_further_apart_than_a_column_are_joined_by_a_straight_line() {
        // One sample every ten columns, rising ten rows each time.
        let points: Vec<(i64, f64)> = (0..10)
            .map(|index| (1_000_000 + index * 10_000, index as f64 * 10.0))
            .collect();
        let spans = spans(&reduce(&points, 10_000, &grid()), row);
        for column in 0..90 {
            assert!(
                !spans.top[column].is_nan(),
                "column {column} is on the line"
            );
            // The line climbs one row per column.
            let expected = 100.0 - column as f32;
            assert!((spans.bottom[column] - expected).abs() < 0.01, "{column}");
            assert!(
                (spans.top[column] - (expected - 1.0)).abs() < 0.01,
                "{column}"
            );
        }
        assert!(spans.top[95].is_nan(), "nothing after the last sample");
    }

    #[test]
    fn a_line_that_enters_and_leaves_the_image_reaches_both_edges() {
        let points = [
            (995_000, 40.0),
            (1_005_000, 40.0),
            (1_095_000, 60.0),
            (1_105_000, 60.0),
        ];
        let reduced = reduce(&points, 100_000, &grid());
        assert!(reduced.before.is_some() && reduced.after.is_some());
        let spans = spans(&reduced, row);
        assert!(!spans.top[0].is_nan() && !spans.top[99].is_nan());
        assert_eq!(
            reduced.extent(),
            Some((40.0, 60.0)),
            "only what is inside counts"
        );
    }

    #[test]
    fn the_interval_is_worked_out_when_the_source_does_not_give_it() {
        let points = [
            (0, 1.0),
            (15_000, 1.0),
            (30_000, 1.0),
            (90_000, 1.0),
            (105_000, 1.0),
        ];
        assert_eq!(interval_of(&points), 15_000);
        assert_eq!(interval_of(&points[..1]), 0);
        assert_eq!(reduce(&points, 0, &grid()).gap_ms, 37_500);
    }

    #[test]
    fn a_panned_image_has_the_same_columns_as_a_fresh_one() {
        let points: Vec<(i64, f64)> = (0..2_000)
            .map(|index| (1_000_000 + index * 137, (index % 17) as f64))
            .collect();
        let wide = reduce(&points, 137, &grid());
        let shifted = Grid {
            first_col: 1_030,
            ..grid()
        };
        let fresh = reduce(&points, 137, &shifted);
        for column in 0..70 {
            let (a, b) = (wide.cols[column + 30], fresh.cols[column]);
            assert_eq!(
                a.map(|c| (c.min, c.max, c.first, c.last)),
                b.map(|c| (c.min, c.max, c.first, c.last))
            );
        }
    }
}
