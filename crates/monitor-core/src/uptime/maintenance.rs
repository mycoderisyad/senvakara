//! Maintenance windows: planned time in which a failing check opens no
//! incident and which uptime leaves out. All times are UTC.

use crate::rules::UnixMs;
use serde::{Deserialize, Serialize};

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;
const WEEK_MS: i64 = 7 * DAY_MS;
const MINUTES_PER_DAY: u16 = 24 * 60;
const MINUTES_PER_WEEK: u32 = 7 * 24 * 60;
/// 1970-01-05, the first Monday after the epoch.
const FIRST_MONDAY_MS: i64 = 4 * DAY_MS;

/// A planned maintenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "repeat", rename_all = "snake_case")]
pub enum MaintenanceWindow {
    /// From `start_ms` up to, not including, `end_ms`.
    Once { start_ms: UnixMs, end_ms: UnixMs },
    /// Every week on `weekday` (0 is Monday, 6 is Sunday) from
    /// `start_minute` after midnight UTC, for `duration_mins`. It may run
    /// past midnight and into the next week.
    Weekly {
        weekday: u8,
        start_minute: u16,
        duration_mins: u32,
    },
}

impl MaintenanceWindow {
    /// What is wrong with the window, as a sentence for the user, or
    /// `None` when it is fine. A window with a problem never matches.
    pub fn problem(&self) -> Option<&'static str> {
        match *self {
            Self::Once { start_ms, end_ms } if end_ms <= start_ms => {
                Some("Set the end of the maintenance after its start.")
            }
            Self::Weekly { weekday, .. } if weekday > 6 => {
                Some("Pick a day of the week from Monday to Sunday.")
            }
            Self::Weekly { start_minute, .. } if start_minute >= MINUTES_PER_DAY => {
                Some("Set a start time between 00:00 and 23:59 UTC.")
            }
            Self::Weekly { duration_mins, .. }
                if duration_mins == 0 || duration_mins > MINUTES_PER_WEEK =>
            {
                Some("Set a length between one minute and one week.")
            }
            _ => None,
        }
    }

    /// Whether `at_ms` falls inside the window.
    pub fn contains(&self, at_ms: UnixMs) -> bool {
        !self.occurrences(at_ms, at_ms.saturating_add(1)).is_empty()
    }

    /// The stretches of the window that overlap `[from_ms, to_ms)`, clipped
    /// to it, in time order.
    pub fn occurrences(&self, from_ms: UnixMs, to_ms: UnixMs) -> Vec<(UnixMs, UnixMs)> {
        if self.problem().is_some() || to_ms <= from_ms {
            return Vec::new();
        }
        let clip = |start: UnixMs, end: UnixMs| {
            let (start, end) = (start.max(from_ms), end.min(to_ms));
            (start < end).then_some((start, end))
        };
        match *self {
            Self::Once { start_ms, end_ms } => clip(start_ms, end_ms).into_iter().collect(),
            Self::Weekly {
                weekday,
                start_minute,
                duration_mins,
            } => {
                let offset = i64::from(weekday) * DAY_MS + i64::from(start_minute) * MINUTE_MS;
                let base = FIRST_MONDAY_MS + offset;
                let length = i64::from(duration_mins) * MINUTE_MS;
                // The first week whose occurrence can still reach `from_ms`.
                let first = (from_ms.saturating_sub(length) - base).div_euclid(WEEK_MS);
                let last = (to_ms - base).div_euclid(WEEK_MS);
                (first..=last)
                    .filter_map(|week| {
                        let start = base + week * WEEK_MS;
                        clip(start, start + length)
                    })
                    .collect()
            }
        }
    }
}

/// The union of every window's stretches inside `[from_ms, to_ms)`, sorted
/// and without overlaps.
pub(super) fn merged(
    windows: &[MaintenanceWindow],
    from_ms: UnixMs,
    to_ms: UnixMs,
) -> Vec<(UnixMs, UnixMs)> {
    let mut all: Vec<_> = windows
        .iter()
        .flat_map(|window| window.occurrences(from_ms, to_ms))
        .collect();
    all.sort_unstable();
    let mut union: Vec<(UnixMs, UnixMs)> = Vec::with_capacity(all.len());
    for (start, end) in all {
        match union.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => union.push((start, end)),
        }
    }
    union
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-07 00:00 UTC, a Monday.
    const MONDAY: UnixMs = 1_796_601_600_000;
    const HOUR_MS: i64 = 60 * MINUTE_MS;

    #[test]
    fn the_test_monday_is_a_monday() {
        assert_eq!((MONDAY - FIRST_MONDAY_MS).rem_euclid(WEEK_MS), 0);
    }

    #[test]
    fn a_weekly_window_matches_its_day_and_time_every_week() {
        // Sundays 23:00 to Monday 01:00 UTC.
        let window = MaintenanceWindow::Weekly {
            weekday: 6,
            start_minute: 23 * 60,
            duration_mins: 120,
        };
        for week in 0..3 {
            let monday = MONDAY + week * WEEK_MS;
            assert!(window.contains(monday - HOUR_MS), "Sunday 23:00");
            assert!(window.contains(monday + 59 * MINUTE_MS), "Monday 00:59");
            assert!(!window.contains(monday + HOUR_MS), "Monday 01:00 is after");
            assert!(!window.contains(monday - HOUR_MS - 1), "before it starts");
        }
    }

    #[test]
    fn occurrences_are_clipped_to_the_range() {
        let window = MaintenanceWindow::Weekly {
            weekday: 0,
            start_minute: 120,
            duration_mins: 60,
        };
        let found = window.occurrences(MONDAY + 150 * MINUTE_MS, MONDAY + 2 * WEEK_MS);
        assert_eq!(
            found,
            vec![
                (MONDAY + 150 * MINUTE_MS, MONDAY + 3 * HOUR_MS),
                (
                    MONDAY + WEEK_MS + 2 * HOUR_MS,
                    MONDAY + WEEK_MS + 3 * HOUR_MS
                ),
            ]
        );
    }

    #[test]
    fn a_once_window_includes_its_start_and_not_its_end() {
        let window = MaintenanceWindow::Once {
            start_ms: 1_000,
            end_ms: 2_000,
        };
        assert!(window.contains(1_000));
        assert!(window.contains(1_999));
        assert!(!window.contains(2_000));
    }

    #[test]
    fn a_window_with_a_problem_says_so_and_matches_nothing() {
        let backwards = MaintenanceWindow::Once {
            start_ms: 2_000,
            end_ms: 1_000,
        };
        assert!(backwards.problem().is_some());
        assert!(!backwards.contains(1_500));
        let no_day = MaintenanceWindow::Weekly {
            weekday: 7,
            start_minute: 0,
            duration_mins: 60,
        };
        assert!(no_day.problem().is_some());
        assert!(!no_day.contains(MONDAY));
    }

    #[test]
    fn overlapping_windows_merge_into_one_stretch() {
        let windows = [
            MaintenanceWindow::Once {
                start_ms: 0,
                end_ms: 10,
            },
            MaintenanceWindow::Once {
                start_ms: 5,
                end_ms: 20,
            },
            MaintenanceWindow::Once {
                start_ms: 30,
                end_ms: 40,
            },
        ];
        assert_eq!(merged(&windows, 0, 100), vec![(0, 20), (30, 40)]);
    }
}
