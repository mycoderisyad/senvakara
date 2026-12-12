//! Charts for the Monitoring section (MON-IMPL-16, decided in MON-SPIKE-05): a time-series
//! chart, a stat with a sparkline, a state bar and the time-range control they share.
//!
//! Rust draws the plot of a chart into an image, with the lowest and highest sample of every
//! pixel column, so a spike of one sample and a gap both stay visible and the number of samples
//! does not matter. Slint draws the frame, labels, legend, read-out and drag band
//! (`ui/components/monitoring/`). One [`ChartGroup`] per screen owns the time range all its
//! charts show.
//!
//! Threads: a plot is drawn on a worker thread ([`render`]) and handed back through the event
//! loop; a pan only moves the finished image, which is drawn half a view wider on each side.
//! The group starts no timer: the caller reports the time with [`ChartGroup::tick`].
//!
//! Limits (MON-SPIKE-05): 8 series per chart, and about 4 million pixels of plot per screen (8
//! charts of 900x260 at scale 1.0, 6 at 1.5). Beyond either, plots are drawn at a lower
//! resolution and stretched, so they get softer instead of slower.

mod axis;
mod clock;
mod columns;
#[cfg(test)]
mod gate;
mod group;
mod plot;
mod range;
mod raster;
mod readout;
mod render;
mod stat;
mod statebar;
mod timeaxis;
mod units;

pub(crate) use self::clock::{
    from_wall_clock, local_offset_ms, moment_text, parse_moment, stretch_text, OffsetFn,
};
pub(crate) use self::group::ChartGroup;
pub(crate) use self::range::{PRESETS, REFRESH_CHOICES};
pub(crate) use self::raster::Rgba;
pub(crate) use self::stat::stat_view;
pub(crate) use self::statebar::{state_bar_view, Interval, State};
pub(crate) use self::units::{format_value, span_text, split_value, Unit};

use slint::{ComponentHandle, Model};

use crate::{MainWindow, Theme};

/// The most series a chart draws at full resolution.
pub(crate) const SERIES_LIMIT: usize = 8;

/// One line of a chart.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Series {
    /// The name in the legend and the read-out.
    pub(crate) label: String,
    /// Which of the eight series colours it takes (`Theme.chart-series`); wraps around.
    pub(crate) colour: usize,
    /// The usual time between two samples in milliseconds; 0 means "work it out". More than
    /// 2.5 of these without a sample is a gap.
    pub(crate) interval_ms: i64,
    /// Time in Unix milliseconds and value, sorted by time. NaN marks a missing sample.
    pub(crate) points: Vec<(i64, f64)>,
}

/// What one chart shows, apart from its series.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ChartSpec {
    pub(crate) title: String,
    pub(crate) unit: Unit,
    /// The ends of the value axis (0 to 100 for a percentage); `None` fits it to the data.
    pub(crate) fixed: Option<(f64, f64)>,
    /// Fill under the line when the chart draws exactly one series.
    pub(crate) fill: bool,
    /// The limit of an alert rule, drawn as a dashed line.
    pub(crate) threshold: Option<f64>,
    /// When an alert fired: start and end in Unix milliseconds, drawn as bands behind the plot.
    pub(crate) firing: Vec<(i64, i64)>,
    /// The sentence shown instead of the plot while the chart has no series at all, saying why
    /// ("History needs the agent. Install it on this host to keep more than the last hour.").
    pub(crate) empty: String,
}

/// The colours and sizes Rust draws with, read once from `ui/theme.slint`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Style {
    pub(crate) series: [Rgba; SERIES_LIMIT],
    pub(crate) grid: Rgba,
    pub(crate) threshold: Rgba,
    /// The firing band, already at its opacity.
    pub(crate) band: Rgba,
    pub(crate) fill_opacity: f32,
    /// The thickness of a series line in logical pixels.
    pub(crate) line: f32,
    /// The size of a stat's sparkline in logical pixels.
    pub(crate) spark: (f32, f32),
}

impl Style {
    /// The chart tokens of the theme. Call it on the UI thread.
    pub(crate) fn from_theme(ui: &MainWindow) -> Style {
        let theme = ui.global::<Theme>();
        let rgba = |colour: slint::Color| {
            Rgba([colour.red(), colour.green(), colour.blue(), colour.alpha()])
        };
        let hues = theme.get_chart_series();
        let mut series = [Rgba::default(); SERIES_LIMIT];
        for (index, slot) in series.iter_mut().enumerate() {
            *slot = rgba(hues.row_data(index).unwrap_or_default());
        }
        Style {
            series,
            grid: rgba(theme.get_chart_grid()),
            threshold: rgba(theme.get_chart_threshold()),
            band: rgba(theme.get_chart_firing()).faded(theme.get_chart_band_opacity()),
            fill_opacity: theme.get_chart_fill_opacity(),
            line: theme.get_chart_line(),
            spark: (theme.get_spark_width(), theme.get_spark_height()),
        }
    }

    /// Opaque, distinct colours for tests, which have no window to read the theme from.
    #[cfg(test)]
    pub(crate) fn for_tests() -> Style {
        let mut series = [Rgba::default(); SERIES_LIMIT];
        for (index, slot) in series.iter_mut().enumerate() {
            *slot = Rgba([10 + 30 * index as u8, 200, 250 - 30 * index as u8, 255]);
        }
        Style {
            series,
            grid: Rgba([40, 40, 40, 255]),
            threshold: Rgba([250, 160, 0, 255]),
            band: Rgba([250, 0, 0, 40]),
            fill_opacity: 0.2,
            line: 1.5,
            spark: (96.0, 32.0),
        }
    }
}
