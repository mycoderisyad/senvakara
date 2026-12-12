//! Drawing a plot off the UI thread: the job a chart hands to a worker, the image that comes
//! back, and the rule that decides whether that image is still wanted.

use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{Rgba8Pixel, SharedPixelBuffer};

use super::axis::YAxis;
use super::columns::Grid;
use super::plot::{draw, Plot};
use super::units::Unit;
use super::{Series, Style};

/// What a chart needs on screen right now: the columns of its view on the absolute time grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Need {
    pub(crate) ms_per_px: f64,
    /// The absolute number of the view's first column, and how many columns the view is wide.
    pub(crate) first_col: i64,
    pub(crate) cols: usize,
    pub(crate) height: usize,
    /// Counts every change of what is drawn: data, hidden series, marks.
    pub(crate) version: u64,
    /// Image pixels per logical pixel.
    pub(crate) scale: f32,
}

impl Need {
    /// The image to draw for this view: half a view wider on each side, so a pan moves the
    /// finished image for a while before a new one is needed (MON-SPIKE-05).
    pub(crate) fn image(&self) -> Grid {
        let margin = self.cols / 2;
        Grid {
            first_col: self.first_col - margin as i64,
            ms_per_px: self.ms_per_px,
            cols: self.cols + 2 * margin,
        }
    }
}

/// Whether an image drawn for `drawn` (with the height and version of `made_for`) can be shown
/// for `need` by moving it sideways: the same data, size and zoom, and the view inside it.
///
/// A result that comes back from a worker and no longer serves the view is dropped: the range
/// was zoomed, the plot resized or the data replaced while it was being drawn.
pub(crate) fn serves(drawn: &Grid, made_for: &Need, need: &Need) -> bool {
    let same_zoom = (drawn.ms_per_px - need.ms_per_px).abs() <= need.ms_per_px.abs() * 1e-9;
    same_zoom
        && made_for.version == need.version
        && made_for.height == need.height
        && made_for.scale == need.scale
        && drawn.first_col <= need.first_col
        && need.first_col + need.cols as i64 <= drawn.first_col + drawn.cols as i64
}

/// One plot to draw. Everything in it is owned or shared, so it crosses to a worker thread.
#[derive(Clone, Debug)]
pub(crate) struct Job {
    /// Which group and chart asked, and the number of the request.
    pub(crate) group: u64,
    pub(crate) chart: i32,
    pub(crate) ticket: u64,
    pub(crate) need: Need,
    pub(crate) series: Arc<Vec<Series>>,
    pub(crate) shown: Vec<bool>,
    pub(crate) unit: Unit,
    pub(crate) fixed: Option<(f64, f64)>,
    pub(crate) fill: bool,
    pub(crate) threshold: Option<f64>,
    pub(crate) firing: Vec<(i64, i64)>,
    /// The moments that get a vertical grid line.
    pub(crate) time_lines: Vec<i64>,
    pub(crate) max_ticks: usize,
    pub(crate) style: Arc<Style>,
}

/// A drawn plot on its way back to the UI thread.
pub(crate) struct Rendered {
    pub(crate) group: u64,
    pub(crate) chart: i32,
    pub(crate) ticket: u64,
    pub(crate) need: Need,
    /// The columns the image covers.
    pub(crate) grid: Grid,
    pub(crate) pixels: SharedPixelBuffer<Rgba8Pixel>,
    pub(crate) axis: YAxis,
    /// How long the drawing took, for the frame-rate gate.
    pub(crate) took: Duration,
}

/// Draw `job`. CPU-heavy: run it off the UI thread ([`spawn`]).
pub(crate) fn render(job: &Job) -> Rendered {
    let started = Instant::now();
    let grid = job.need.image();
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(grid.cols as u32, job.need.height as u32);
    let plot = Plot {
        series: &job.series,
        shown: &job.shown,
        grid,
        height: job.need.height,
        unit: job.unit,
        fixed: job.fixed,
        fill: job.fill,
        threshold: job.threshold,
        bands: &job.firing,
        time_lines: &job.time_lines,
        grid_lines: true,
        style: &job.style,
        scale: job.need.scale,
        max_ticks: job.max_ticks,
    };
    let axis = draw(&plot, pixels.make_mut_bytes());
    Rendered {
        group: job.group,
        chart: job.chart,
        ticket: job.ticket,
        need: job.need,
        grid,
        pixels,
        axis,
        took: started.elapsed(),
    }
}

/// Draw `job` on a worker thread of its own and hand the image to its group on the UI thread.
/// The worker holds no UI state: it finds the group again by number when it is done, and a
/// group that has gone away since simply never hears of it.
pub(crate) fn spawn(job: Job) {
    std::thread::spawn(move || {
        let rendered = render(&job);
        let _ = slint::invoke_from_event_loop(move || super::group::deliver_to(rendered));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need() -> Need {
        Need {
            ms_per_px: 4_000.0,
            first_col: 10_000,
            cols: 900,
            height: 260,
            version: 3,
            scale: 1.0,
        }
    }

    #[test]
    fn the_image_is_half_a_view_wider_on_each_side() {
        let image = need().image();
        assert_eq!((image.first_col, image.cols), (9_550, 1_800));
        assert_eq!(image.ms_per_px, 4_000.0);
    }

    #[test]
    fn a_pan_inside_the_image_is_served_and_one_past_its_edge_is_not() {
        let made_for = need();
        let image = made_for.image();
        for (shift, expected) in [
            (0, true),
            (-450, true),
            (450, true),
            (-451, false),
            (451, false),
        ] {
            let panned = Need {
                first_col: made_for.first_col + shift,
                ..made_for
            };
            assert_eq!(
                serves(&image, &made_for, &panned),
                expected,
                "shift {shift}"
            );
        }
    }

    #[test]
    fn a_result_for_another_zoom_size_or_data_is_stale() {
        let made_for = need();
        let image = made_for.image();
        let zoomed = Need {
            ms_per_px: 2_000.0,
            first_col: 20_000,
            ..made_for
        };
        let resized = Need {
            height: 300,
            ..made_for
        };
        let newer = Need {
            version: 4,
            ..made_for
        };
        let rescaled = Need {
            scale: 1.5,
            ..made_for
        };
        for stale in [zoomed, resized, newer, rescaled] {
            assert!(!serves(&image, &made_for, &stale), "{stale:?}");
        }
    }

    #[test]
    fn a_job_renders_an_image_of_the_asked_size_with_its_axis() {
        let points: Vec<(i64, f64)> = (0..7_200)
            .map(|index| (40_000_000 + index * 1_000, 20.0 + (index % 60) as f64))
            .collect();
        let job = Job {
            group: 1,
            chart: 2,
            ticket: 7,
            need: need(),
            series: Arc::new(vec![Series {
                label: "cpu".into(),
                colour: 0,
                interval_ms: 1_000,
                points,
            }]),
            shown: vec![true],
            unit: Unit::Percent,
            fixed: Some((0.0, 100.0)),
            fill: true,
            threshold: Some(90.0),
            firing: vec![(41_000_000, 41_600_000)],
            time_lines: vec![40_800_000],
            max_ticks: 5,
            style: Arc::new(Style::for_tests()),
        };
        let rendered = render(&job);
        assert_eq!((rendered.chart, rendered.ticket), (2, 7));
        assert_eq!(
            (rendered.pixels.width(), rendered.pixels.height()),
            (1_800, 260)
        );
        assert_eq!(rendered.grid, job.need.image());
        assert_eq!(rendered.axis.ticks.len(), 5);
        assert!(rendered.pixels.as_bytes().iter().any(|byte| *byte != 0));
    }
}
