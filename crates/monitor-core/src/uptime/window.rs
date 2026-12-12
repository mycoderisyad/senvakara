//! The status window and the incidents it opens and closes.

use super::{CheckResult, MaintenanceWindow, Outcome};
use crate::rules::UnixMs;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Most checks a window may look back over.
const MAX_CHECKS: u16 = 100;

/// "Down when `failures` of the last `checks` checks failed." Up again once
/// fewer than `failures` of the last `checks` failed, so recovery is judged
/// by the same window as the outage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusWindow {
    pub checks: u16,
    pub failures: u16,
}

impl Default for StatusWindow {
    /// Three failures out of the last five. Starting value: one or two lost
    /// packets open nothing, three failed checks in a row open the incident
    /// after the third (three minutes at a one-minute interval).
    fn default() -> Self {
        Self {
            checks: 5,
            failures: 3,
        }
    }
}

impl StatusWindow {
    /// The window with both numbers in range: 1 to [`MAX_CHECKS`] checks,
    /// 1 to `checks` failures.
    fn bounded(self) -> (usize, usize) {
        let checks = self.checks.clamp(1, MAX_CHECKS);
        let failures = self.failures.clamp(1, checks);
        (usize::from(checks), usize::from(failures))
    }
}

/// Whether the checked thing is up, as the window decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// No check counted yet.
    Unknown,
    Up,
    Down,
}

/// One outage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incident {
    /// Time of the earliest failed check in the window that opened it.
    pub started_ms: UnixMs,
    /// Time of the check that closed it; `None` while open.
    pub ended_ms: Option<UnixMs>,
    /// The reason of that first failed check.
    pub cause: String,
    /// Failed checks counted from the first one to the close.
    pub failed_checks: u32,
}

/// An incident opening or closing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum IncidentEvent {
    Opened(Incident),
    Closed(Incident),
}

/// One counted check in the window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Counted {
    at_ms: UnixMs,
    /// The reason, for a failed check.
    failure: Option<String>,
}

/// The status of one check over time. Serde data: save it and continue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracker {
    recent: VecDeque<Counted>,
    status: Status,
    open: Option<Incident>,
    last_at_ms: Option<UnixMs>,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    pub fn new() -> Self {
        Self {
            recent: VecDeque::new(),
            status: Status::Unknown,
            open: None,
            last_at_ms: None,
        }
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn open_incident(&self) -> Option<&Incident> {
        self.open.as_ref()
    }

    /// Takes the next check result and returns the incident it opened or
    /// closed, if any.
    ///
    /// - A check that did not run counts for neither side.
    /// - Inside a maintenance window a failed check is not counted, so no
    ///   incident opens and an open one does not grow; a passing check is
    ///   counted, so an outage that is fixed during maintenance closes.
    /// - Results are taken in the order they arrive. One stamped earlier
    ///   than the previous (a clock that went backwards) is taken at the
    ///   previous time, so incident times never run backwards.
    pub fn record(
        &mut self,
        window: StatusWindow,
        result: &CheckResult,
        maintenance: &[MaintenanceWindow],
    ) -> Option<IncidentEvent> {
        let at_ms = self
            .last_at_ms
            .map_or(result.at_ms, |last| last.max(result.at_ms));
        let failure = match &result.outcome {
            Outcome::NotRun { .. } => return None,
            Outcome::Down { .. } if maintenance.iter().any(|w| w.contains(result.at_ms)) => {
                return None;
            }
            Outcome::Down { reason } => Some(reason.clone()),
            Outcome::Up => None,
        };
        self.last_at_ms = Some(at_ms);
        let (checks, failures) = window.bounded();
        if failure.is_some() {
            if let Some(open) = &mut self.open {
                open.failed_checks += 1;
            }
        }
        self.recent.push_back(Counted { at_ms, failure });
        while self.recent.len() > checks {
            self.recent.pop_front();
        }
        let failed = self.recent.iter().filter(|c| c.failure.is_some()).count();
        if failed >= failures {
            self.status = Status::Down;
            if self.open.is_some() {
                return None;
            }
            let first = self.recent.iter().find(|c| c.failure.is_some())?;
            let incident = Incident {
                started_ms: first.at_ms,
                ended_ms: None,
                cause: first.failure.clone().unwrap_or_default(),
                failed_checks: u32::try_from(failed).unwrap_or(u32::MAX),
            };
            self.open = Some(incident.clone());
            return Some(IncidentEvent::Opened(incident));
        }
        self.status = Status::Up;
        let mut closed = self.open.take()?;
        closed.ended_ms = Some(at_ms);
        Some(IncidentEvent::Closed(closed))
    }
}

/// Every incident in `results` (in arrival order), the last one still
/// open when the stream ends while down.
pub fn incidents(
    window: StatusWindow,
    results: &[CheckResult],
    maintenance: &[MaintenanceWindow],
) -> Vec<Incident> {
    let mut tracker = Tracker::new();
    let mut found = Vec::new();
    for result in results {
        if let Some(IncidentEvent::Closed(incident)) = tracker.record(window, result, maintenance) {
            found.push(incident);
        }
    }
    found.extend(tracker.open);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: UnixMs = 60_000;

    fn up(minute: i64) -> CheckResult {
        CheckResult::up(minute * MINUTE, 120)
    }

    fn down(minute: i64) -> CheckResult {
        CheckResult::down(minute * MINUTE, format!("refused at {minute}"))
    }

    fn feed(tracker: &mut Tracker, results: &[CheckResult]) -> Vec<IncidentEvent> {
        results
            .iter()
            .filter_map(|r| tracker.record(StatusWindow::default(), r, &[]))
            .collect()
    }

    #[test]
    fn one_failed_check_opens_nothing() {
        let mut tracker = Tracker::new();
        assert!(feed(&mut tracker, &[up(0), down(1), up(2), up(3)]).is_empty());
        assert_eq!(tracker.status(), Status::Up);
    }

    #[test]
    fn two_scattered_failures_out_of_five_open_nothing() {
        let mut tracker = Tracker::new();
        let results = [down(0), up(1), up(2), down(3), up(4), down(5)];
        assert!(feed(&mut tracker, &results[..5]).is_empty());
        // down(0) has left the window, so 3 and 5 are two of five.
        assert!(feed(&mut tracker, &results[5..]).is_empty());
    }

    #[test]
    fn the_configured_number_of_failures_opens_an_incident_with_its_cause() {
        let mut tracker = Tracker::new();
        let events = feed(&mut tracker, &[up(0), down(1), up(2), down(3), down(4)]);
        assert_eq!(
            events,
            vec![IncidentEvent::Opened(Incident {
                started_ms: MINUTE,
                ended_ms: None,
                cause: "refused at 1".into(),
                failed_checks: 3,
            })]
        );
        assert_eq!(tracker.status(), Status::Down);
        assert!(feed(&mut tracker, &[down(5)]).is_empty(), "opens only once");
        assert_eq!(tracker.open_incident().map(|i| i.failed_checks), Some(4));
    }

    #[test]
    fn a_window_of_one_opens_on_the_first_failure() {
        let mut tracker = Tracker::new();
        let window = StatusWindow {
            checks: 1,
            failures: 1,
        };
        let event = tracker.record(window, &down(0), &[]);
        assert!(matches!(event, Some(IncidentEvent::Opened(_))));
    }

    #[test]
    fn recovery_closes_the_incident_once_the_window_clears() {
        let mut tracker = Tracker::new();
        feed(&mut tracker, &[down(0), down(1), down(2)]);
        assert!(
            feed(&mut tracker, &[up(3), up(4)]).is_empty(),
            "3 of 5 still failed"
        );
        let events = feed(&mut tracker, &[up(5)]);
        let [IncidentEvent::Closed(incident)] = events.as_slice() else {
            panic!("expected one close, got {events:?}");
        };
        assert_eq!(incident.started_ms, 0);
        assert_eq!(incident.ended_ms, Some(5 * MINUTE));
        assert_eq!(incident.failed_checks, 3);
        assert_eq!(tracker.status(), Status::Up);
    }

    #[test]
    fn a_check_that_did_not_run_counts_for_neither_side() {
        let mut tracker = Tracker::new();
        let not_run = CheckResult::not_run(MINUTE, "hub restarting");
        feed(&mut tracker, &[down(0), not_run.clone(), not_run, down(2)]);
        assert_eq!(tracker.status(), Status::Up);
        assert!(matches!(
            feed(&mut tracker, &[down(3)]).as_slice(),
            [IncidentEvent::Opened(_)]
        ));
    }

    #[test]
    fn a_maintenance_window_mutes_failures_inside_it() {
        let maintenance = [MaintenanceWindow::Once {
            start_ms: 10 * MINUTE,
            end_ms: 20 * MINUTE,
        }];
        let results: Vec<_> = (10..20).map(down).collect();
        assert!(incidents(StatusWindow::default(), &results, &maintenance).is_empty());
        // The same outage after the window opens an incident.
        let after: Vec<_> = (10..23).map(down).collect();
        let found = incidents(StatusWindow::default(), &after, &maintenance);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].started_ms, 20 * MINUTE);
    }

    #[test]
    fn an_outage_fixed_during_maintenance_closes_inside_it() {
        let maintenance = [MaintenanceWindow::Once {
            start_ms: 3 * MINUTE,
            end_ms: 30 * MINUTE,
        }];
        let results = [down(0), down(1), down(2), down(3), up(4), up(5), up(6)];
        let found = incidents(StatusWindow::default(), &results, &maintenance);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].ended_ms, Some(6 * MINUTE));
        assert_eq!(
            found[0].failed_checks, 3,
            "the muted failure is not counted"
        );
    }

    #[test]
    fn a_result_from_a_clock_that_went_back_never_moves_times_backwards() {
        let mut tracker = Tracker::new();
        feed(&mut tracker, &[down(10), down(11), down(12)]);
        let events = feed(&mut tracker, &[up(1), up(2), up(3)]);
        let [IncidentEvent::Closed(incident)] = events.as_slice() else {
            panic!("expected one close, got {events:?}");
        };
        assert_eq!(incident.ended_ms, Some(12 * MINUTE));
    }

    #[test]
    fn a_tracker_saved_as_json_continues_like_one_kept_in_memory() {
        let results = [
            up(0),
            down(1),
            down(2),
            down(3),
            up(4),
            up(5),
            up(6),
            down(7),
        ];
        let mut kept = Tracker::new();
        let mut saved = Tracker::new();
        for result in &results {
            let first = kept.record(StatusWindow::default(), result, &[]);
            let text = serde_json::to_string(&saved).expect("tracker serialises");
            saved = serde_json::from_str(&text).expect("tracker reads back");
            let second = saved.record(StatusWindow::default(), result, &[]);
            assert_eq!(first, second);
            assert_eq!(kept, saved);
        }
    }

    #[test]
    fn incidents_lists_closed_ones_and_the_one_still_open() {
        let results = [
            down(0),
            down(1),
            down(2),
            up(3),
            up(4),
            up(5),
            down(6),
            down(7),
            down(8),
        ];
        let found = incidents(StatusWindow::default(), &results, &[]);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].ended_ms, Some(5 * MINUTE));
        assert_eq!(found[1].ended_ms, None);
        assert_eq!(found[1].started_ms, 6 * MINUTE);
    }
}
