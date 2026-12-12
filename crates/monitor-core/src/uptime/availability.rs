//! Uptime over a time range, from stored check results.

use super::maintenance::merged;
use super::{CheckResult, MaintenanceWindow, Outcome};
use crate::rules::{secs_to_ms, UnixMs};
use serde::{Deserialize, Serialize};

/// How the time of a range was spent, in milliseconds. The four parts add
/// up to the length of the range.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Availability {
    pub up_ms: i64,
    pub down_ms: i64,
    /// Time no result stood for, or a check did not run.
    pub no_data_ms: i64,
    /// Time inside maintenance windows, left out of the percentage.
    pub maintenance_ms: i64,
}

impl Availability {
    /// Up time as a percentage of the time outside maintenance, or `None`
    /// when no such time is left. No data counts against it: time we did
    /// not see is not time we know was up.
    pub fn percent(&self) -> Option<f64> {
        let counted = self.up_ms + self.down_ms + self.no_data_ms;
        (counted > 0).then(|| self.up_ms as f64 * 100.0 / counted as f64)
    }
}

/// Measures `[from_ms, to_ms)` from `results` of a check that runs every
/// `interval_secs`.
///
/// Each result stands for the time from its check to the next result, but
/// for at most two intervals: one late or lost check leaves no gap, two in
/// a row do. A result from before `from_ms` still covers the start of the
/// range. Up and down come from each check's own outcome, not from the
/// status window, so the percentage can be recounted by hand from the
/// stored checks. Results may come in any order.
pub fn availability(
    results: &[CheckResult],
    interval_secs: u64,
    from_ms: UnixMs,
    to_ms: UnixMs,
    maintenance: &[MaintenanceWindow],
) -> Availability {
    if to_ms <= from_ms {
        return Availability::default();
    }
    let longest = secs_to_ms(interval_secs).saturating_mul(2);
    let paused = merged(maintenance, from_ms, to_ms);
    let maintenance_ms: i64 = paused.iter().map(|(start, end)| end - start).sum();
    let mut sorted: Vec<&CheckResult> = results.iter().collect();
    sorted.sort_by_key(|result| result.at_ms);
    let mut up_ms = 0;
    let mut down_ms = 0;
    for (index, result) in sorted.iter().enumerate() {
        let mut end = result.at_ms.saturating_add(longest);
        if let Some(next) = sorted.get(index + 1) {
            end = end.min(next.at_ms);
        }
        let (start, end) = (result.at_ms.max(from_ms), end.min(to_ms));
        if start >= end {
            continue;
        }
        let length = end - start - overlap(&paused, start, end);
        match result.outcome {
            Outcome::Up => up_ms += length,
            Outcome::Down { .. } => down_ms += length,
            Outcome::NotRun { .. } => {}
        }
    }
    Availability {
        up_ms,
        down_ms,
        no_data_ms: (to_ms - from_ms) - maintenance_ms - up_ms - down_ms,
        maintenance_ms,
    }
}

/// How much of `[start, end)` the sorted, disjoint `stretches` cover.
fn overlap(stretches: &[(UnixMs, UnixMs)], start: UnixMs, end: UnixMs) -> i64 {
    stretches
        .iter()
        .map(|&(from, to)| (to.min(end) - from.max(start)).max(0))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: UnixMs = 60_000;

    fn up(minute: i64) -> CheckResult {
        CheckResult::up(minute * MINUTE, 80)
    }

    fn down(minute: i64) -> CheckResult {
        CheckResult::down(minute * MINUTE, "timeout")
    }

    #[test]
    fn a_check_every_minute_all_up_is_one_hundred_percent() {
        let results: Vec<_> = (0..60).map(up).collect();
        let measured = availability(&results, 60, 0, 60 * MINUTE, &[]);
        assert_eq!(measured.up_ms, 60 * MINUTE);
        assert_eq!(measured.percent(), Some(100.0));
    }

    #[test]
    fn down_minutes_count_as_down_as_counted_by_hand() {
        // 60 checks, 6 of them down: 54 of 60 minutes up.
        let results: Vec<_> = (0..60)
            .map(|m| {
                if (20..26).contains(&m) {
                    down(m)
                } else {
                    up(m)
                }
            })
            .collect();
        let measured = availability(&results, 60, 0, 60 * MINUTE, &[]);
        assert_eq!(measured.down_ms, 6 * MINUTE);
        assert_eq!(measured.percent(), Some(90.0));
    }

    #[test]
    fn a_gap_in_the_results_is_no_data_and_not_up() {
        // Checks for the first 30 minutes only; the last result stands for
        // two minutes, then nothing.
        let results: Vec<_> = (0..30).map(up).collect();
        let measured = availability(&results, 60, 0, 60 * MINUTE, &[]);
        assert_eq!(measured.up_ms, 31 * MINUTE);
        assert_eq!(measured.no_data_ms, 29 * MINUTE);
        let percent = measured.percent().expect("time was counted");
        assert!((percent - 31.0 * 100.0 / 60.0).abs() < 1e-9);
    }

    #[test]
    fn one_lost_check_leaves_no_gap_but_two_do() {
        let one_lost: Vec<_> = [0, 1, 3, 4].into_iter().map(up).collect();
        let measured = availability(&one_lost, 60, 0, 5 * MINUTE, &[]);
        assert_eq!(measured.no_data_ms, 0);
        let two_lost: Vec<_> = [0, 1, 4].into_iter().map(up).collect();
        let measured = availability(&two_lost, 60, 0, 5 * MINUTE, &[]);
        assert_eq!(measured.no_data_ms, MINUTE);
    }

    #[test]
    fn a_check_that_did_not_run_is_no_data() {
        let results = [up(0), CheckResult::not_run(MINUTE, "hub restarting"), up(2)];
        let measured = availability(&results, 60, 0, 3 * MINUTE, &[]);
        assert_eq!(measured.no_data_ms, MINUTE);
        assert_eq!(measured.up_ms, 2 * MINUTE);
    }

    #[test]
    fn maintenance_is_left_out_of_the_percentage() {
        let results: Vec<_> = (0..60)
            .map(|m| {
                if (10..20).contains(&m) {
                    down(m)
                } else {
                    up(m)
                }
            })
            .collect();
        let maintenance = [MaintenanceWindow::Once {
            start_ms: 10 * MINUTE,
            end_ms: 20 * MINUTE,
        }];
        let measured = availability(&results, 60, 0, 60 * MINUTE, &maintenance);
        assert_eq!(measured.maintenance_ms, 10 * MINUTE);
        assert_eq!(measured.down_ms, 0);
        assert_eq!(measured.percent(), Some(100.0));
    }

    #[test]
    fn a_result_before_the_range_covers_its_start() {
        let results = [up(-1), up(0)];
        let measured = availability(&results, 60, -MINUTE / 2, MINUTE, &[]);
        assert_eq!(measured.up_ms, MINUTE + MINUTE / 2);
    }

    #[test]
    fn a_range_with_nothing_but_maintenance_has_no_percentage() {
        let maintenance = [MaintenanceWindow::Once {
            start_ms: 0,
            end_ms: MINUTE,
        }];
        let measured = availability(&[], 60, 0, MINUTE, &maintenance);
        assert_eq!(measured.percent(), None);
        assert_eq!(availability(&[], 60, 0, MINUTE, &[]).percent(), Some(0.0));
    }
}
