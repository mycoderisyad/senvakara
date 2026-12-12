//! Turning the state of a group into what Slint draws: a chart's row (image placement, tick
//! labels, legend, read-out, empty sentence) and the view of the time-range control.

use slint::{Color, Image, Model, VecModel};

use crate::{ChartSeries, ChartTick, ChartView, TimeRangeView};

use super::super::clock::{field_text, moment_text, stretch_text};
use super::super::plot::{pad, row_of};
use super::super::range::REFRESH_CHOICES;
use super::super::readout::{sample_at, value_text};
use super::super::timeaxis::{step_for, ticks_at};
use super::super::units::span_text;
use super::{Chart, ChartGroup};

/// How many time labels fit under a plot `width` logical pixels wide: one per 90 pixels.
pub(super) fn time_ticks_for(width: f32) -> usize {
    ((width / 90.0) as usize).clamp(2, 12)
}

/// How many value labels fit beside a plot `height` logical pixels high: one per 44 pixels.
pub(super) fn value_ticks_for(height: f32) -> usize {
    ((height / 44.0) as usize).clamp(2, 8)
}

/// Make `model` hold `rows`, touching only the rows that differ, so labels that did not
/// change are not laid out again.
fn fill<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (index, row) in rows.into_iter().enumerate() {
        if model.row_data(index).as_ref() != Some(&row) {
            model.set_row_data(index, row);
        }
    }
}

/// The sentence shown over a plot with nothing to draw, saying why; empty when there is data.
fn empty_text(chart: &Chart, from_ms: i64, to_ms: i64) -> String {
    if chart.series.is_empty() {
        return if chart.spec.empty.is_empty() {
            "No data for this chart yet.".to_string()
        } else {
            chart.spec.empty.clone()
        };
    }
    if !chart.shown.iter().any(|shown| *shown) {
        return "Every series is hidden. Choose a name in the legend to show it.".to_string();
    }
    let in_view = chart.series.iter().any(|series| {
        let start = series.points.partition_point(|(at_ms, _)| *at_ms < from_ms);
        series.points[start..]
            .iter()
            .take_while(|(at_ms, _)| *at_ms <= to_ms)
            .any(|(_, value)| !value.is_nan())
    });
    if in_view {
        String::new()
    } else {
        "No samples in this time range.".to_string()
    }
}

impl ChartGroup {
    /// Write the row of chart `index` from the state as it is now. Cheap: no pixel is drawn.
    pub(super) fn publish(&self, index: usize) {
        let range = self.range.borrow();
        let charts = self.charts.borrow();
        let Some(chart) = charts.get(index) else {
            return;
        };
        let (from_ms, to_ms) = (range.start_ms(), range.end_ms());
        let span = range.span_ms() as f64;
        let (width, height) = chart.size;
        let offset = &*self.offset;
        let x_of = |at_ms: f64| ((at_ms - from_ms as f64) / span) as f32 * width;

        let (image, image_x, image_width) = match &chart.drawn {
            Some(drawn) => (
                drawn.image.clone(),
                x_of(drawn.grid.start_ms()),
                x_of(drawn.grid.end_ms()) - x_of(drawn.grid.start_ms()),
            ),
            None => (Image::default(), 0.0, 0.0),
        };
        let y_ticks = chart.drawn.iter().flat_map(|drawn| {
            drawn.axis.ticks.iter().map(|tick| ChartTick {
                pos: row_of(&drawn.axis, tick.value, height, pad(self.style.line)),
                label: tick.label.as_str().into(),
            })
        });
        let step = step_for(range.span_ms(), time_ticks_for(width));
        let x_ticks = ticks_at(from_ms, to_ms, step, offset)
            .into_iter()
            .map(|tick| ChartTick {
                pos: x_of(tick.at_ms as f64),
                label: tick.label.into(),
            });

        let hue = |colour: usize| {
            let [red, green, blue, alpha] = self.style.series[colour % self.style.series.len()].0;
            Color::from_argb_u8(alpha, red, green, blue)
        };
        let is_shown = |position: usize| chart.shown.get(position) != Some(&false);
        let legend = chart
            .series
            .iter()
            .enumerate()
            .map(|(position, series)| ChartSeries {
                label: series.label.as_str().into(),
                hue: hue(series.colour),
                shown: is_shown(position),
                value: Default::default(),
            });
        let hover_ms = chart
            .hover
            .filter(|_| width >= 1.0)
            .map(|x| from_ms + (span * f64::from(x.clamp(0.0, width) / width)).round() as i64);
        let readout: Vec<ChartSeries> = hover_ms
            .iter()
            .flat_map(|at_ms| {
                chart
                    .series
                    .iter()
                    .enumerate()
                    .filter(|(position, _)| is_shown(*position))
                    .map(|(_, series)| ChartSeries {
                        label: series.label.as_str().into(),
                        hue: hue(series.colour),
                        shown: true,
                        value: value_text(series, chart.spec.unit, *at_ms).into(),
                    })
            })
            .collect();
        // The read-out names the moment of the sample it shows when the series agree on one.
        let hover_time = hover_ms.map(|at_ms| {
            let sampled = chart
                .series
                .iter()
                .enumerate()
                .filter(|(position, _)| is_shown(*position))
                .find_map(|(_, series)| sample_at(series, at_ms));
            moment_text(sampled.map_or(at_ms, |(sample_ms, _)| sample_ms), offset)
        });

        let names: Vec<&str> = chart
            .series
            .iter()
            .map(|series| series.label.as_str())
            .collect();
        let empty = empty_text(chart, from_ms, to_ms);
        let summary = if empty.is_empty() {
            format!(
                "{}, {}. Series: {}.",
                chart.spec.title,
                stretch_text(from_ms, to_ms, offset),
                names.join(", ")
            )
        } else {
            format!("{}. {empty}", chart.spec.title)
        };

        fill(&chart.y_ticks, y_ticks.collect());
        fill(&chart.x_ticks, x_ticks.collect());
        fill(&chart.legend, legend.collect());
        fill(&chart.readout, readout);
        self.model.set_row_data(
            index,
            ChartView {
                id: index as i32,
                title: chart.spec.title.as_str().into(),
                image,
                image_x,
                image_width,
                y_ticks: chart.y_ticks.clone().into(),
                x_ticks: chart.x_ticks.clone().into(),
                series: chart.legend.clone().into(),
                readout: chart.readout.clone().into(),
                empty: empty.into(),
                hover: hover_ms.is_some(),
                hover_x: chart.hover.unwrap_or_default().clamp(0.0, width.max(0.0)),
                hover_time: hover_time.unwrap_or_default().into(),
                summary: summary.into(),
            },
        );
    }

    /// The view model of the group's `TimeRangeControl`. Ask again after every change
    /// ([`ChartGroup::on_range_changed`]).
    pub(crate) fn range_view(&self) -> TimeRangeView {
        let range = self.range.borrow();
        let offset = &*self.offset;
        let (refresh_on, every_s) = range.refresh();
        let summary = if range.is_live() {
            format!("Live, last {}", span_text(range.span_ms()))
        } else {
            format!(
                "Paused, {}",
                stretch_text(range.start_ms(), range.end_ms(), offset)
            )
        };
        TimeRangeView {
            presets: self.presets.clone(),
            preset: range.preset_s().unwrap_or(0) as i32,
            live: range.is_live(),
            summary: summary.into(),
            from_text: field_text(self.fields.get().0, offset).into(),
            to_text: field_text(self.fields.get().1, offset).into(),
            problem: self.problem.borrow().as_str().into(),
            refresh_on,
            refresh_choices: self.refresh_choices.clone(),
            refresh_index: REFRESH_CHOICES
                .iter()
                .position(|(seconds, _)| *seconds == every_s)
                .unwrap_or(0) as i32,
            can_back: range.can_pan(-1),
            can_forward: range.can_pan(1),
            // A screen whose source does not reach as far back as the presets says so itself.
            locked_above: 0,
            locked_reason: Default::default(),
        }
    }
}
