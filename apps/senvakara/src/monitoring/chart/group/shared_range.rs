//! What the user does to the time range of a group: a drag on a chart, the keys, and the
//! time-range control. Every chart of the group follows.

use super::super::clock::{from_wall_clock, parse_moment};
use super::super::range::REFRESH_CHOICES;
use super::ChartGroup;

/// What one press of an arrow key pans, as a share of the view.
const PAN_STEP: f64 = 0.1;

impl ChartGroup {
    /// A drag over the plot of chart `id` from `from_x` to `to_x` (logical pixels, either
    /// order): every chart of the group zooms to that stretch of time.
    pub(crate) fn zoom_drag(&self, id: i32, from_x: f32, to_x: f32) {
        let Some(width) = self.plot_width(id) else {
            return;
        };
        if width < 1.0 {
            return;
        }
        let moment = |x: f32| {
            let range = self.range.borrow();
            let share = f64::from(x.clamp(0.0, width) / width);
            range.start_ms() + (range.span_ms() as f64 * share).round() as i64
        };
        let (a_ms, b_ms) = (moment(from_x), moment(to_x));
        if self.range.borrow_mut().zoom_to(a_ms, b_ms) {
            self.range_changed();
        }
    }

    /// Left (`-1`) or Right (`1`): move every chart a tenth of the view.
    pub(crate) fn pan_step(&self, direction: i32) {
        let delta = (self.range.borrow().span_ms() as f64 * PAN_STEP) as i64
            * i64::from(direction.signum());
        if self.range.borrow_mut().pan(delta) {
            self.range_changed();
        }
    }

    /// Plus (`1`) shows half as much time, Minus (`-1`) twice as much.
    pub(crate) fn zoom_step(&self, direction: i32) {
        let factor = if direction > 0 { 0.5 } else { 2.0 };
        if self.range.borrow_mut().zoom(factor) {
            self.range_changed();
        }
    }

    /// A relative preset of the time-range control: the last `seconds`, live.
    pub(crate) fn preset(&self, seconds: i32) {
        self.problem.borrow_mut().clear();
        self.range.borrow_mut().preset(i64::from(seconds) * 1000);
        self.range_changed();
    }

    /// "Back to live": follow now again with the same length of view.
    pub(crate) fn back_to_live(&self) {
        self.range.borrow_mut().back_to_live();
        self.range_changed();
    }

    /// The absolute fields of the time-range control were applied. Text that is not a date, or
    /// a stretch that cannot be shown, leaves the range as it is and sets the control's problem.
    pub(crate) fn absolute(&self, from_text: &str, to_text: &str) {
        let parsed = parse_moment(from_text)
            .map_err(|problem| format!("Start: {problem}"))
            .and_then(|from| {
                let to = parse_moment(to_text).map_err(|problem| format!("End: {problem}"))?;
                Ok((
                    from_wall_clock(from, &*self.offset),
                    from_wall_clock(to, &*self.offset),
                ))
            });
        let result =
            parsed.and_then(|(from_ms, to_ms)| self.range.borrow_mut().absolute(from_ms, to_ms));
        *self.problem.borrow_mut() = result.err().unwrap_or_default();
        self.range_changed();
    }

    /// Show the stretch from `from_ms` to `to_ms` ("Jump to cause"). A stretch that cannot be
    /// shown leaves the range as it is and sets the control's problem.
    pub(crate) fn absolute_ms(&self, from_ms: i64, to_ms: i64) {
        let result = self.range.borrow_mut().absolute(from_ms, to_ms);
        *self.problem.borrow_mut() = result.err().unwrap_or_default();
        self.range_changed();
    }

    /// Auto refresh was switched, or another interval picked (a row of `REFRESH_CHOICES`).
    pub(crate) fn set_refresh(&self, on: bool, choice: i32) {
        let (every_s, _) = REFRESH_CHOICES[(choice.max(0) as usize).min(REFRESH_CHOICES.len() - 1)];
        self.range.borrow_mut().set_refresh(on, every_s);
        self.notify();
    }

    /// The oldest moment the source has data for; a pan or a zoom stops there.
    pub(crate) fn set_oldest(&self, oldest_ms: Option<i64>) {
        self.range.borrow_mut().set_oldest(oldest_ms);
        self.notify();
    }

    /// The clock moved to `now_ms`; the monitoring scheduler calls this, the group has no
    /// timer. A live range follows, which moves the finished images and draws nothing new
    /// until one runs out; a paused range does nothing at all. Returns true when auto refresh
    /// is due: fetch new data and call [`ChartGroup::set_series`].
    pub(crate) fn tick(&self, now_ms: i64) -> bool {
        let ticked = self.range.borrow_mut().tick(now_ms);
        if ticked.moved {
            self.sync();
            self.notify();
        }
        ticked.refresh
    }

    /// The time range on screen: start and end in Unix milliseconds.
    pub(crate) fn window(&self) -> (i64, i64) {
        let range = self.range.borrow();
        (range.start_ms(), range.end_ms())
    }

    /// The range to hold samples for: the view and one view width on each side
    /// (MON-SPIKE-05), cut at now.
    pub(crate) fn data_window(&self) -> (i64, i64) {
        let range = self.range.borrow();
        (
            range.start_ms() - range.span_ms(),
            (range.end_ms() + range.span_ms()).min(range.now_ms()),
        )
    }
}
