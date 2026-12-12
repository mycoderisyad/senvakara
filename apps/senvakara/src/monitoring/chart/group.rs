//! The charts of one screen and the time range they share: what the user does to one chart
//! (drag to zoom, pan, pick a preset) moves all of them, and each asks for a new image only
//! when the one it has cannot be moved into place.

mod publish;
mod shared_range;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use slint::{Image, Model, ModelRc, SharedString, VecModel};

use crate::{ChartSeries, ChartTick, ChartView, RangeChoice};

use super::axis::YAxis;
use super::clock::local_offset_ms;
use super::columns::Grid;
use super::range::{TimeRange, PRESETS, REFRESH_CHOICES};
use super::render::{self, serves, Job, Need, Rendered};
use super::timeaxis::{step_for, ticks_at};
use super::{ChartSpec, Series, Style, SERIES_LIMIT};

/// The plot pixels one screen draws at full resolution: about what 8 charts of 900x260 hold at
/// scale 1.0 and 6 at 1.5, the limits MON-SPIKE-05 measured. Past it every plot of the group is
/// drawn at a lower resolution and stretched.
pub(crate) const PLOT_PIXEL_BUDGET: f32 = 2_500_000.0;
/// The lowest resolution a plot is drawn at, as a share of the screen's.
const LOWEST_DETAIL: f32 = 0.25;

thread_local! {
    /// The live groups by number, so an image that comes back from a worker finds its group
    /// without the worker holding any UI state.
    static GROUPS: RefCell<Vec<(u64, Weak<ChartGroup>)>> = const { RefCell::new(Vec::new()) };
    static NEXT_GROUP: Cell<u64> = const { Cell::new(1) };
}

/// Hand an image from a worker to its group, if that still exists. UI thread only.
pub(super) fn deliver_to(rendered: Rendered) {
    let group = GROUPS.with(|groups| {
        groups
            .borrow()
            .iter()
            .find(|(id, _)| *id == rendered.group)
            .and_then(|(_, group)| group.upgrade())
    });
    if let Some(group) = group {
        group.deliver(rendered);
    }
}

/// The image a chart shows, the columns it covers and the axis it was drawn against.
struct Drawn {
    grid: Grid,
    made_for: Need,
    image: Image,
    axis: YAxis,
}

/// One chart of a group.
struct Chart {
    spec: ChartSpec,
    series: Arc<Vec<Series>>,
    /// Which series the legend has switched on, by position.
    shown: Vec<bool>,
    /// Counts every change of what is drawn.
    version: u64,
    /// The size of the plot in logical pixels; zero until Slint has laid it out.
    size: (f32, f32),
    drawn: Option<Drawn>,
    /// The request a worker is drawing; one at a time per chart.
    flying: Option<u64>,
    tickets: u64,
    /// Where the pointer is over the plot, in logical pixels from its left edge.
    hover: Option<f32>,
    // The nested models stay the same objects for the life of the chart, so replacing the
    // chart's row does not rebuild its labels (MON-SPIKE-05, finding 6).
    y_ticks: Rc<VecModel<ChartTick>>,
    x_ticks: Rc<VecModel<ChartTick>>,
    legend: Rc<VecModel<ChartSeries>>,
    readout: Rc<VecModel<ChartSeries>>,
}

/// The charts of one screen and their shared time range. Lives on the UI thread; make one per
/// screen with [`ChartGroup::new`], bind [`ChartGroup::model`] to the screen's charts and
/// forward each chart's callbacks to the methods here by the chart's `id`.
pub(crate) struct ChartGroup {
    id: u64,
    style: Arc<Style>,
    /// Physical pixels per logical pixel of the window.
    scale: Cell<f32>,
    range: RefCell<TimeRange>,
    charts: RefCell<Vec<Chart>>,
    model: Rc<VecModel<ChartView>>,
    presets: ModelRc<RangeChoice>,
    refresh_choices: ModelRc<SharedString>,
    /// The range as the absolute fields of the control show it: what it was after the user's
    /// last change. The clock moving a live range does not rewrite a field being typed in.
    fields: Cell<(i64, i64)>,
    /// Why the last absolute entry was not applied; empty when it was.
    problem: RefCell<String>,
    /// What to add to a UTC moment for the local wall clock.
    offset: Box<dyn Fn(i64) -> i64>,
    /// Draws a job off the UI thread; tests collect the jobs instead.
    spawner: Box<dyn Fn(Job)>,
    listener: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ChartGroup {
    /// A group that shows the last hour up to `now_ms`, live, for a window at `scale`
    /// (`ui.window().scale_factor()`), drawn with `style` ([`Style::from_theme`]).
    pub(crate) fn new(style: Style, scale: f32, now_ms: i64) -> Rc<ChartGroup> {
        ChartGroup::with(
            style,
            scale,
            now_ms,
            Box::new(local_offset_ms),
            Box::new(render::spawn),
        )
    }

    /// [`ChartGroup::new`] with the time zone and the worker given, for tests.
    pub(crate) fn with(
        style: Style,
        scale: f32,
        now_ms: i64,
        offset: Box<dyn Fn(i64) -> i64>,
        spawner: Box<dyn Fn(Job)>,
    ) -> Rc<ChartGroup> {
        let id = NEXT_GROUP.with(|next| next.replace(next.get() + 1));
        let presets: Vec<RangeChoice> = PRESETS
            .iter()
            .map(|(seconds, label)| RangeChoice {
                seconds: *seconds as i32,
                label: (*label).into(),
            })
            .collect();
        let refresh_choices: Vec<SharedString> = REFRESH_CHOICES
            .iter()
            .map(|(_, label)| SharedString::from(*label))
            .collect();
        let group = Rc::new(ChartGroup {
            id,
            style: Arc::new(style),
            scale: Cell::new(scale.max(0.1)),
            range: RefCell::new(TimeRange::new(now_ms, 3_600_000)),
            charts: RefCell::new(Vec::new()),
            model: Rc::new(VecModel::default()),
            presets: ModelRc::from(Rc::new(VecModel::from(presets))),
            refresh_choices: ModelRc::from(Rc::new(VecModel::from(refresh_choices))),
            fields: Cell::new((now_ms - 3_600_000, now_ms)),
            problem: RefCell::new(String::new()),
            offset,
            spawner,
            listener: RefCell::new(None),
        });
        GROUPS.with(|groups| {
            let mut groups = groups.borrow_mut();
            groups.retain(|(_, group)| group.strong_count() > 0);
            groups.push((id, Rc::downgrade(&group)));
        });
        group
    }

    /// The charts as view models, one row per chart in the order they were added.
    pub(crate) fn model(&self) -> ModelRc<ChartView> {
        self.model.clone().into()
    }

    /// Call `listener` whenever the time range changes, so the screen can refresh its
    /// `TimeRangeControl` ([`ChartGroup::range_view`]) and fetch data for the new range.
    pub(crate) fn on_range_changed(&self, listener: impl Fn() + 'static) {
        *self.listener.borrow_mut() = Some(Rc::new(listener));
    }

    /// Add a chart and return its id: its row in [`ChartGroup::model`].
    pub(crate) fn add(&self, spec: ChartSpec) -> i32 {
        let id = {
            let mut charts = self.charts.borrow_mut();
            charts.push(Chart {
                spec,
                series: Arc::new(Vec::new()),
                shown: Vec::new(),
                version: 0,
                size: (0.0, 0.0),
                drawn: None,
                flying: None,
                tickets: 0,
                hover: None,
                y_ticks: Rc::new(VecModel::default()),
                x_ticks: Rc::new(VecModel::default()),
                legend: Rc::new(VecModel::default()),
                readout: Rc::new(VecModel::default()),
            });
            charts.len() - 1
        };
        self.model.push(ChartView::default());
        self.publish(id);
        id as i32
    }

    /// Replace the series of chart `id`. Hidden series stay hidden as long as the labels are
    /// the same as before. For a smooth pan, give the samples of [`ChartGroup::data_window`].
    pub(crate) fn set_series(&self, id: i32, series: Vec<Series>) {
        self.edit(id, |chart| {
            let same_labels = chart.series.len() == series.len()
                && chart
                    .series
                    .iter()
                    .zip(&series)
                    .all(|(old, new)| old.label == new.label);
            if !same_labels {
                chart.shown = vec![true; series.len()];
            }
            chart.series = Arc::new(series);
        });
    }

    /// Replace the title, unit, axis range, threshold, firing bands or empty sentence of
    /// chart `id`.
    pub(crate) fn set_spec(&self, id: i32, spec: ChartSpec) {
        self.edit(id, |chart| chart.spec = spec);
    }

    /// Show or hide one series of chart `id` (a click on its legend entry).
    pub(crate) fn toggle_series(&self, id: i32, index: i32) {
        self.edit(id, |chart| {
            if let Some(shown) = chart.shown.get_mut(index.max(0) as usize) {
                *shown = !*shown;
            }
        });
    }

    /// The plot of chart `id` was laid out at `width` by `height` logical pixels.
    pub(crate) fn resized(&self, id: i32, width: f32, height: f32) {
        let changed = self.with_chart(id, |chart| {
            let size = (width.max(0.0), height.max(0.0));
            let changed =
                (chart.size.0 - size.0).abs() > 0.5 || (chart.size.1 - size.1).abs() > 0.5;
            if changed {
                chart.size = size;
            }
            changed
        });
        if changed == Some(true) {
            self.sync();
        }
    }

    /// The window moved to a screen with another scale factor.
    pub(crate) fn set_scale(&self, scale: f32) {
        if (self.scale.get() - scale).abs() > 0.001 && scale > 0.0 {
            self.scale.set(scale);
            self.sync();
        }
    }

    /// The pointer is over the plot of chart `id`, `x` logical pixels from its left edge.
    /// Only that chart's read-out changes; nothing is drawn again.
    pub(crate) fn hover(&self, id: i32, x: f32) {
        if self.with_chart(id, |chart| chart.hover = Some(x)).is_some() {
            self.publish(id as usize);
        }
    }

    /// The pointer left the plot of chart `id`.
    pub(crate) fn hover_end(&self, id: i32) {
        if self
            .with_chart(id, |chart| chart.hover.take())
            .flatten()
            .is_some()
        {
            self.publish(id as usize);
        }
    }

    /// An image came back from a worker. It is shown when it still serves the view, and
    /// dropped when the range, the size or the data changed while it was drawn; either way the
    /// chart then asks again if it needs to. Returns whether the image was taken.
    pub(crate) fn deliver(&self, rendered: Rendered) -> bool {
        let index = rendered.chart.max(0) as usize;
        let taken = {
            let range = self.range.borrow();
            let detail = self.detail();
            let mut charts = self.charts.borrow_mut();
            let Some(chart) = charts.get_mut(index) else {
                return false;
            };
            if chart.flying != Some(rendered.ticket) {
                return false;
            }
            chart.flying = None;
            let wanted = self
                .need(chart, &range, detail)
                .is_some_and(|need| serves(&rendered.grid, &rendered.need, &need));
            if wanted {
                chart.drawn = Some(Drawn {
                    grid: rendered.grid,
                    made_for: rendered.need,
                    image: Image::from_rgba8_premultiplied(rendered.pixels),
                    axis: rendered.axis,
                });
            }
            wanted
        };
        self.request();
        self.publish(index);
        taken
    }

    /// Change chart `id` in a way that needs a new image.
    fn edit(&self, id: i32, change: impl FnOnce(&mut Chart)) {
        let found = self.with_chart(id, |chart| {
            change(chart);
            chart.version += 1;
        });
        if found.is_some() {
            self.request();
            self.publish(id as usize);
        }
    }

    /// The width of the plot of chart `id` in logical pixels; `None` for an unknown chart.
    pub(super) fn plot_width(&self, id: i32) -> Option<f32> {
        self.with_chart(id, |chart| chart.size.0)
    }

    fn with_chart<T>(&self, id: i32, work: impl FnOnce(&mut Chart) -> T) -> Option<T> {
        let mut charts = self.charts.borrow_mut();
        usize::try_from(id)
            .ok()
            .and_then(|index| charts.get_mut(index))
            .map(work)
    }

    /// The user changed the time range.
    pub(super) fn range_changed(&self) {
        self.fields.set(self.window());
        self.sync();
        self.notify();
    }

    pub(super) fn notify(&self) {
        // The listener may call back into the group: it runs with no borrow held.
        let listener = self.listener.borrow().clone();
        if let Some(listener) = listener {
            listener();
        }
    }

    /// The share of the screen's resolution plots are drawn at: 1 within the limits of
    /// MON-SPIKE-05, lower when the group's plots hold more pixels than the budget.
    fn detail(&self) -> f32 {
        let scale = self.scale.get();
        let pixels: f32 = self
            .charts
            .borrow()
            .iter()
            .map(|chart| chart.size.0 * chart.size.1 * scale * scale)
            .sum();
        (PLOT_PIXEL_BUDGET / pixels.max(1.0))
            .sqrt()
            .clamp(LOWEST_DETAIL, 1.0)
    }

    /// What `chart` needs on screen for `range`; `None` until its plot has a size.
    fn need(&self, chart: &Chart, range: &TimeRange, detail: f32) -> Option<Need> {
        if chart.size.0 < 1.0 || chart.size.1 < 1.0 {
            return None;
        }
        // More series than the limit cost more per column, so they get fewer columns.
        let drawn = chart.shown.iter().filter(|shown| **shown).count().max(1);
        let crowding = (SERIES_LIMIT as f32 / drawn as f32).min(1.0);
        let scale = self.scale.get() * (detail * crowding).max(LOWEST_DETAIL);
        let cols = (chart.size.0 * scale).round().max(1.0) as usize;
        let ms_per_px = range.span_ms() as f64 / cols as f64;
        Some(Need {
            ms_per_px,
            first_col: (range.start_ms() as f64 / ms_per_px).floor() as i64,
            cols,
            height: (chart.size.1 * scale).round().max(1.0) as usize,
            version: chart.version,
            scale,
        })
    }

    /// Ask for the images that are missing, then show every chart as it is now: the image it
    /// has, shifted or stretched into place, until a new one arrives.
    pub(super) fn sync(&self) {
        self.request();
        for index in 0..self.model.row_count() {
            self.publish(index);
        }
    }

    /// Ask a worker for every image that is missing or cannot be moved into place. A chart
    /// with a request under way waits for it: one worker per chart at a time.
    fn request(&self) {
        let mut jobs = Vec::new();
        {
            let range = self.range.borrow();
            let detail = self.detail();
            let mut charts = self.charts.borrow_mut();
            for (index, chart) in charts.iter_mut().enumerate() {
                let Some(need) = self.need(chart, &range, detail) else {
                    continue;
                };
                let served = chart
                    .drawn
                    .as_ref()
                    .is_some_and(|drawn| serves(&drawn.grid, &drawn.made_for, &need));
                if served || chart.flying.is_some() {
                    continue;
                }
                chart.tickets += 1;
                chart.flying = Some(chart.tickets);
                let image = need.image();
                let step = step_for(range.span_ms(), publish::time_ticks_for(chart.size.0));
                let lines = ticks_at(
                    image.start_ms() as i64,
                    image.end_ms() as i64,
                    step,
                    &*self.offset,
                );
                jobs.push(Job {
                    group: self.id,
                    chart: index as i32,
                    ticket: chart.tickets,
                    need,
                    series: chart.series.clone(),
                    shown: chart.shown.clone(),
                    unit: chart.spec.unit,
                    fixed: chart.spec.fixed,
                    fill: chart.spec.fill,
                    threshold: chart.spec.threshold,
                    firing: chart.spec.firing.clone(),
                    time_lines: lines.into_iter().map(|tick| tick.at_ms).collect(),
                    max_ticks: publish::value_ticks_for(chart.size.1),
                    style: self.style.clone(),
                });
            }
        }
        // No borrow is held here: a spawner may answer at once.
        for job in jobs {
            (self.spawner)(job);
        }
    }
}
