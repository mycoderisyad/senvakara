//! The time range every chart of one screen shows: the last hour following the clock, or a
//! stretch the user picked, panned or zoomed to. A pure state machine; it starts no timer.

#[cfg(test)]
mod tests;

/// The shortest stretch a chart shows.
pub(crate) const MIN_SPAN_MS: i64 = 10_000;
/// The longest, when the source has not said how far back it goes.
const MAX_SPAN_MS: i64 = 400 * 86_400_000;

/// The relative ranges of the time-range control: seconds and the word on the button.
pub(crate) const PRESETS: [(i64, &str); 7] = [
    (300, "5 min"),
    (900, "15 min"),
    (3_600, "1 h"),
    (21_600, "6 h"),
    (86_400, "24 h"),
    (604_800, "7 d"),
    (2_592_000, "30 d"),
];

/// How often auto refresh may ask for new data: seconds and the word in the list.
pub(crate) const REFRESH_CHOICES: [(i64, &str); 5] = [
    (5, "5 s"),
    (10, "10 s"),
    (30, "30 s"),
    (60, "1 min"),
    (300, "5 min"),
];

/// What a tick of the clock changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ticked {
    /// The view moved, because it follows now.
    pub(crate) moved: bool,
    /// Auto refresh is on and its interval has passed: fetch new data.
    pub(crate) refresh: bool,
}

/// The shared time range. Times are Unix milliseconds.
///
/// Live means the right edge is now and moves with every [`TimeRange::tick`]. A pan, a drag
/// zoom or an absolute entry ends live; only [`TimeRange::back_to_live`] or a preset returns to
/// it. Nothing reaches past now. A pan or a zoom also stops at the oldest data the source has;
/// a preset or an absolute entry may start before it, and the charts then show that part empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TimeRange {
    from_ms: i64,
    to_ms: i64,
    live: bool,
    now_ms: i64,
    oldest_ms: Option<i64>,
    refresh_on: bool,
    refresh_every_ms: i64,
    refreshed_ms: i64,
}

impl TimeRange {
    /// The last `span_ms` up to `now_ms`, live, with auto refresh on every 10 seconds.
    pub(crate) fn new(now_ms: i64, span_ms: i64) -> TimeRange {
        let span = span_ms.clamp(MIN_SPAN_MS, MAX_SPAN_MS);
        TimeRange {
            from_ms: now_ms - span,
            to_ms: now_ms,
            live: true,
            now_ms,
            oldest_ms: None,
            refresh_on: true,
            refresh_every_ms: 10_000,
            refreshed_ms: now_ms,
        }
    }

    pub(crate) fn start_ms(&self) -> i64 {
        self.from_ms
    }

    pub(crate) fn end_ms(&self) -> i64 {
        self.to_ms
    }

    pub(crate) fn span_ms(&self) -> i64 {
        self.to_ms - self.from_ms
    }

    pub(crate) fn is_live(&self) -> bool {
        self.live
    }

    pub(crate) fn now_ms(&self) -> i64 {
        self.now_ms
    }

    /// Auto refresh: whether it is on, and its interval in seconds.
    pub(crate) fn refresh(&self) -> (bool, i64) {
        (self.refresh_on, self.refresh_every_ms / 1000)
    }

    /// The preset this range is, in seconds: live with exactly that span. `None` otherwise.
    pub(crate) fn preset_s(&self) -> Option<i64> {
        let span = self.span_ms();
        PRESETS
            .iter()
            .map(|(seconds, _)| *seconds)
            .find(|seconds| self.live && seconds * 1000 == span)
    }

    /// Whether [`TimeRange::pan`] can still move the view back (`-1`) or forward (`1`).
    pub(crate) fn can_pan(&self, direction: i32) -> bool {
        if direction < 0 {
            self.floor_ms().is_none_or(|floor| self.from_ms > floor)
        } else {
            self.to_ms < self.now_ms
        }
    }

    /// The clock moved to `now_ms`. A live range follows it; a paused one stays. Says whether
    /// the view moved and whether auto refresh is due (it is never due while paused: the past
    /// does not change).
    pub(crate) fn tick(&mut self, now_ms: i64) -> Ticked {
        let mut ticked = Ticked::default();
        self.now_ms = now_ms;
        if self.live {
            let span = self.span_ms();
            ticked.moved = self.to_ms != now_ms;
            self.to_ms = now_ms;
            self.from_ms = now_ms - span;
            if self.refresh_on && now_ms - self.refreshed_ms >= self.refresh_every_ms {
                self.refreshed_ms = now_ms;
                ticked.refresh = true;
            }
        } else if self.to_ms > now_ms {
            // The clock was set back: nothing may reach past now.
            ticked.moved = true;
            self.place(self.from_ms, self.span_ms());
        }
        ticked
    }

    /// Turn auto refresh on or off and set its interval (at least one second).
    pub(crate) fn set_refresh(&mut self, on: bool, every_s: i64) {
        self.refresh_on = on;
        self.refresh_every_ms = every_s.max(1) * 1000;
        self.refreshed_ms = self.now_ms;
    }

    /// The oldest moment the source has data for, when it is known. A view that already starts
    /// before it stays where it is.
    pub(crate) fn set_oldest(&mut self, oldest_ms: Option<i64>) {
        self.oldest_ms = oldest_ms.map(|oldest| oldest.min(self.now_ms - MIN_SPAN_MS));
    }

    /// Show the last `span_ms`, live.
    pub(crate) fn preset(&mut self, span_ms: i64) {
        let span = span_ms.clamp(MIN_SPAN_MS, MAX_SPAN_MS);
        self.live = true;
        self.to_ms = self.now_ms;
        self.from_ms = self.now_ms - span;
    }

    /// Follow now again, keeping the length of the view.
    pub(crate) fn back_to_live(&mut self) {
        self.preset(self.span_ms());
    }

    /// Show exactly `from_ms` to `to_ms`, paused. An end in the future is cut at now. Returns
    /// the sentence to show when the stretch cannot be shown; the range is then unchanged.
    pub(crate) fn absolute(&mut self, from_ms: i64, to_ms: i64) -> Result<(), String> {
        if from_ms >= to_ms {
            return Err("The start must be before the end.".into());
        }
        if from_ms >= self.now_ms {
            return Err("That range lies in the future. Pick a start before now.".into());
        }
        let to_ms = to_ms.min(self.now_ms);
        if to_ms - from_ms < MIN_SPAN_MS {
            return Err("Pick a range of at least 10 seconds.".into());
        }
        if to_ms - from_ms > MAX_SPAN_MS {
            return Err("Pick a range of at most 400 days.".into());
        }
        self.live = false;
        self.from_ms = from_ms;
        self.to_ms = to_ms;
        Ok(())
    }

    /// Zoom to the stretch a drag marked, in either direction, paused. A stretch shorter than
    /// the minimum grows around its middle. Says whether the view changed.
    pub(crate) fn zoom_to(&mut self, a_ms: i64, b_ms: i64) -> bool {
        let before = (self.from_ms, self.to_ms, self.live);
        let (from, to) = (a_ms.min(b_ms), a_ms.max(b_ms));
        let span = (to - from).max(MIN_SPAN_MS);
        let from = from - (span - (to - from)) / 2;
        self.live = false;
        self.place(from, span);
        before != (self.from_ms, self.to_ms, self.live)
    }

    /// Zoom by `factor` (0.5 shows half as much time, 2.0 twice as much). A live range keeps
    /// its right edge on now and stays live; a paused one keeps its middle. Says whether the
    /// view changed.
    pub(crate) fn zoom(&mut self, factor: f64) -> bool {
        if !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        let before = (self.from_ms, self.to_ms);
        let span =
            ((self.span_ms() as f64 * factor).round() as i64).clamp(MIN_SPAN_MS, MAX_SPAN_MS);
        if self.live {
            self.place(self.now_ms - span, span);
        } else {
            let middle = self.from_ms + self.span_ms() / 2;
            self.place(middle - span / 2, span);
        }
        before != (self.from_ms, self.to_ms)
    }

    /// Move the view by `delta_ms` (negative is back in time), keeping its length. Stops at the
    /// oldest data and at now. A move that changes the view pauses a live range; reaching now
    /// again does not resume it. Says whether the view changed.
    pub(crate) fn pan(&mut self, delta_ms: i64) -> bool {
        let before = self.from_ms;
        self.place(self.from_ms.saturating_add(delta_ms), self.span_ms());
        let moved = self.from_ms != before;
        if moved {
            self.live = false;
        }
        moved
    }

    /// The earliest moment a pan or a zoom may reach: the oldest data, or the view's own start
    /// when a preset or an absolute entry already put it before that.
    fn floor_ms(&self) -> Option<i64> {
        self.oldest_ms.map(|oldest| oldest.min(self.from_ms))
    }

    /// Put the view at `from_ms` for `span_ms`, pushed back inside the bounds.
    fn place(&mut self, from_ms: i64, span_ms: i64) {
        let floor = self.floor_ms();
        let room = floor.map_or(MAX_SPAN_MS, |floor| self.now_ms - floor);
        let span = span_ms.clamp(MIN_SPAN_MS, room.max(MIN_SPAN_MS));
        let mut from = from_ms.min(self.now_ms - span);
        if let Some(floor) = floor {
            from = from.max(floor);
        }
        self.from_ms = from;
        self.to_ms = from + span;
    }
}
