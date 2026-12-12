//! History in the Metrics tab (MON-IMPL-40, ADR-053): what the agent of the component's host
//! kept beyond the 60 minutes of the live window, joined with that window in the same charts.
//!
//! Live values stay agentless (`ring`). When the range on screen starts before the live window
//! does, the part before it is read from the agent with `monitoring_history`: one read at a
//! time, a request counter that drops the answer to an older question, and at most
//! [`MAX_POINTS`] points per line. Without an answering agent the presets beyond the live
//! window are locked and the tab says the backend's sentence. Nothing read here is written to
//! disk; it is dropped with the charts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{HistoryScope, HistorySeries, HistoryView};
use senvakara_app::CoreError;

use crate::inventory::friendly;
use crate::App;

use super::chart::Series;
use super::now_ms;
use super::ring::{Signal, LIVE_WINDOW_MS};
use super::wording::sentence;

/// The signals of the charts and their names in the agent's store.
pub(super) const SIGNALS: [(Signal, &str); 5] = [
    (Signal::Cpu, "cpu.percent"),
    (Signal::Memory, "memory.used"),
    (Signal::Pids, "pids"),
    (Signal::DiskRead, "disk.read_rate"),
    (Signal::DiskWrite, "disk.write_rate"),
];
/// The most points one line is read with: more than a plot has pixel columns across the three
/// view widths it holds, and far below the backend's cap of 5,000.
pub(super) const MAX_POINTS: usize = 1_500;
/// How far back the agent keeps anything: its coarsest tier, 180 days.
pub(super) const REACH_MS: i64 = 180 * 86_400_000;
/// What is asked for while nothing longer is wanted, to learn whether an agent answers.
const PROBE_MS: i64 = 300_000;
/// How long a failed read is left alone before the same stretch is asked for again.
const RETRY_MS: i64 = 60_000;

/// Whether the host of the charted component keeps history.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum Reach {
    /// Not asked yet, or the question is under way.
    #[default]
    Unknown,
    Available,
    /// No agent answers; the backend's sentence says why and what to do.
    Unavailable(String),
}

impl Reach {
    /// Why the presets beyond the live window cannot be picked; empty when they can.
    pub(super) fn locked_reason(&self) -> String {
        match self {
            Reach::Unknown => "Checking whether this host keeps history.".to_string(),
            Reach::Available => String::new(),
            Reach::Unavailable(why) => sentence(why),
        }
    }
}

/// One answer of the agent, as the charts hold it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Held {
    pub(super) from_ms: i64,
    pub(super) to_ms: i64,
    /// The longest time between two points of any line, in milliseconds.
    pub(super) step_ms: i64,
    lines: Vec<(Signal, Vec<(i64, f64)>)>,
}

impl Held {
    /// What `view` holds for the signals of the charts.
    pub(super) fn of(view: &HistoryView) -> Held {
        let lines: Vec<(Signal, Vec<(i64, f64)>)> = SIGNALS
            .iter()
            .filter_map(|(signal, name)| {
                let series = view.series.iter().find(|series| series.signal == *name)?;
                Some((*signal, points_of(series)))
            })
            .collect();
        Held {
            from_ms: view.from.saturating_mul(1000),
            to_ms: view.to.saturating_mul(1000),
            step_ms: view
                .series
                .iter()
                .map(|series| i64::from(series.step_secs) * 1000)
                .max()
                .unwrap_or(0),
            lines,
        }
    }

    /// Put the history of `signal` before the live samples of `series`.
    pub(super) fn extend(&self, signal: Signal, series: &mut Series) {
        let Some((_, history)) = self.lines.iter().find(|(held, _)| *held == signal) else {
            return;
        };
        if history.is_empty() {
            return;
        }
        series.points = join(history, &series.points);
        series.interval_ms = series.interval_ms.max(self.step_ms);
    }
}

/// The points of one series in Unix milliseconds, sorted by time, each moment once. A roll-up
/// is drawn at its mean.
pub(super) fn points_of(series: &HistorySeries) -> Vec<(i64, f64)> {
    let mut points: Vec<(i64, f64)> = series
        .points
        .iter()
        .filter(|point| point.mean.is_finite())
        .map(|point| (point.ts.saturating_mul(1000), point.mean))
        .collect();
    points.sort_by_key(|(at_ms, _)| *at_ms);
    points.dedup_by_key(|(at_ms, _)| *at_ms);
    points
}

/// `history` up to where `live` starts, then `live`: no moment is drawn twice, and the line
/// stays sorted by time. With no live sample the history stands alone.
pub(super) fn join(history: &[(i64, f64)], live: &[(i64, f64)]) -> Vec<(i64, f64)> {
    let Some((first_live, _)) = live.first() else {
        return history.to_vec();
    };
    let cut = history.partition_point(|(at_ms, _)| at_ms < first_live);
    let mut joined = Vec::with_capacity(cut + live.len());
    joined.extend_from_slice(&history[..cut]);
    joined.extend_from_slice(live);
    joined
}

/// The stretch to read from the agent for a chart that holds `window`, or `None` when the live
/// window covers it. `live_oldest` is the oldest live sample of the component, `interval_ms`
/// the time between two live reads.
pub(super) fn wanted(
    window: (i64, i64),
    now_ms: i64,
    live_oldest: Option<i64>,
    interval_ms: i64,
) -> Option<(i64, i64)> {
    let from = window.0.max(now_ms - REACH_MS);
    let to = window.1.min(now_ms);
    if to - from < 1_000 {
        return None;
    }
    // A live window that starts within a few reads of the range leaves nothing to add.
    let slack = (interval_ms * 3).max(30_000);
    let covered = live_oldest.is_some_and(|oldest| oldest <= from + slack);
    (!covered).then_some((from, to))
}

/// Whether what is `held` already answers `want`: it starts early enough, and it ends where
/// the live window takes over (or at the end of the stretch when there is no live sample).
pub(super) fn covers(held: &Held, want: (i64, i64), live_oldest: Option<i64>) -> bool {
    // The seam with the live window must stay within a couple of steps, or it shows as a gap;
    // the start may miss a sliver of a long range without anyone seeing it.
    let seam = (held.step_ms * 2).max(60_000);
    let start = seam.max((want.1 - want.0) / 50);
    let until = live_oldest.map_or(want.1, |oldest| oldest.min(want.1));
    held.from_ms <= want.0 + start && held.to_ms + seam >= until
}

/// Whether `want` is the stretch `failed` was, give or take what a live range moves in the
/// time a failed read is left alone: asking again would only fail again.
pub(super) fn same_stretch(failed: (i64, i64), want: (i64, i64)) -> bool {
    let span = want.1 - want.0;
    let slack = RETRY_MS.max(span / 50);
    (failed.0 - want.0).abs() <= slack && ((failed.1 - failed.0) - span).abs() <= slack
}

/// What the tab says under the range: what the charts hold, and why history is missing.
pub(super) fn note(interval_secs: u64, reach: &Reach, problem: &str) -> String {
    let mut text = match reach {
        Reach::Available => {
            let every = if interval_secs == 0 {
                String::new()
            } else {
                format!(", read every {interval_secs} s")
            };
            format!(
                "These charts join what the host's agent kept (up to 180 days, coarser the \
                 further back) with the last {} minutes{every} while Monitoring is open.",
                LIVE_WINDOW_MS / 60_000
            )
        }
        Reach::Unknown => format!(
            "{} {}",
            super::metrics::note(interval_secs),
            reach.locked_reason()
        ),
        Reach::Unavailable(_) => format!(
            "{} Longer ranges are off: {}",
            super::metrics::note(interval_secs),
            reach.locked_reason()
        ),
    };
    if !problem.is_empty() {
        text.push_str(" History could not be read: ");
        text.push_str(&sentence(problem));
    }
    text
}

/// The history of the charts on screen.
#[derive(Default)]
pub(super) struct History {
    /// Bumped by every question and whenever the charts change: an answer to an older one is
    /// dropped.
    request: Cell<u64>,
    /// A read is under way; the next one waits for its answer.
    flying: Cell<bool>,
    /// The charts changed while a read was under way: ask again when it answers.
    again: Cell<bool>,
    reach: RefCell<Reach>,
    held: RefCell<Option<Held>>,
    /// Why the last read failed, as a sentence; empty when it did not.
    problem: RefCell<String>,
    /// The stretch whose read failed, and until when it is left alone.
    failed: Cell<Option<((i64, i64), i64)>>,
}

impl History {
    pub(super) fn reach(&self) -> Reach {
        self.reach.borrow().clone()
    }

    pub(super) fn problem(&self) -> String {
        self.problem.borrow().clone()
    }

    /// Put what is held before the live samples of `series`.
    pub(super) fn extend(&self, signal: Signal, series: &mut Series) {
        if let Some(held) = self.held.borrow().as_ref() {
            held.extend(signal, series);
        }
    }

    /// Other charts are shown, or none: what was read is about nothing on screen any more.
    pub(super) fn reset(&self) {
        self.request.set(self.request.get() + 1);
        self.again.set(false);
        *self.reach.borrow_mut() = Reach::Unknown;
        self.held.borrow_mut().take();
        self.problem.borrow_mut().clear();
        self.failed.set(None);
    }
}

impl App {
    /// Read the history the charts on screen miss, when they miss any. Called whenever the
    /// charts, their range or the clock change; a stretch whose read just failed is left alone
    /// for a minute.
    pub(super) fn monitoring_history_sync(self: &Rc<Self>) {
        let history = &self.mon.charts.history;
        let Some((component_id, window)) = self.monitoring_charts_window() else {
            return;
        };
        if history.flying.get() {
            history.again.set(true);
            return;
        }
        let now = now_ms();
        let live_oldest = self
            .mon
            .live
            .borrow()
            .rings
            .oldest_ms([component_id.as_str()]);
        let interval_ms = self.mon.interval_secs.get() as i64 * 1000;
        let want = wanted(window, now, live_oldest, interval_ms);
        let stretch = match (history.reach(), want) {
            (Reach::Unavailable(_), _) => return,
            // The first question also says whether an agent answers at all.
            (Reach::Unknown, None) => (now - PROBE_MS, now),
            (Reach::Available, None) => return,
            (_, Some(want)) => {
                let held = history.held.borrow();
                if held
                    .as_ref()
                    .is_some_and(|held| covers(held, want, live_oldest))
                {
                    return;
                }
                want
            }
        };
        if history
            .failed
            .get()
            .is_some_and(|(failed, until)| now < until && same_stretch(failed, stretch))
        {
            return;
        }
        let request = history.request.get() + 1;
        history.request.set(request);
        history.flying.set(true);
        let backend = self.backend.clone();
        let scope = HistoryScope::Component { component_id };
        let signals: Vec<String> = SIGNALS.iter().map(|(_, name)| name.to_string()).collect();
        let (from, to) = (stretch.0.div_euclid(1000), stretch.1.div_euclid(1000) + 1);
        self.run(
            async move {
                backend
                    .monitoring_history(scope, signals, from, to, MAX_POINTS)
                    .await
            },
            move |app, result| app.monitoring_history_done(request, stretch, result),
        );
    }

    fn monitoring_history_done(
        self: &Rc<Self>,
        request: u64,
        stretch: (i64, i64),
        result: Result<HistoryView, CoreError>,
    ) {
        let history = &self.mon.charts.history;
        history.flying.set(false);
        let again = history.again.replace(false);
        if request != history.request.get() {
            // The charts changed since: the answer is about another component or was reset.
            self.monitoring_history_sync();
            return;
        }
        match result {
            Ok(view) => {
                history.problem.borrow_mut().clear();
                history.failed.set(None);
                match &view.unavailable {
                    Some(why) => {
                        *history.reach.borrow_mut() = Reach::Unavailable(why.clone());
                        history.held.borrow_mut().take();
                    }
                    None => {
                        *history.reach.borrow_mut() = Reach::Available;
                        *history.problem.borrow_mut() = view
                            .series
                            .iter()
                            .find_map(|series| series.problem.clone())
                            .unwrap_or_default();
                        *history.held.borrow_mut() = Some(Held::of(&view));
                    }
                }
            }
            Err(error) => {
                *history.problem.borrow_mut() = friendly(&error);
                history.failed.set(Some((stretch, now_ms() + RETRY_MS)));
            }
        }
        self.monitoring_history_applied();
        if again {
            self.monitoring_history_sync();
        }
    }
}

#[cfg(test)]
mod tests;
