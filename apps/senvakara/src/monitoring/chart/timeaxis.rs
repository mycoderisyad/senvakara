//! The time axis of a chart: which moments get a label, from a view of a minute to one of
//! months, on round local times.

use chrono::{Datelike, NaiveDate, Timelike};

use super::clock::{from_wall_clock, wall_clock, OffsetFn};

const SECOND: i64 = 1_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The distances between labels a chart may use, shortest first.
const STEPS: [i64; 21] = [
    SECOND,
    2 * SECOND,
    5 * SECOND,
    10 * SECOND,
    15 * SECOND,
    30 * SECOND,
    MINUTE,
    2 * MINUTE,
    5 * MINUTE,
    10 * MINUTE,
    15 * MINUTE,
    30 * MINUTE,
    HOUR,
    2 * HOUR,
    3 * HOUR,
    6 * HOUR,
    12 * HOUR,
    DAY,
    2 * DAY,
    7 * DAY,
    14 * DAY,
];
/// Beyond two weeks the labels fall on the first of a month, every so many months.
const MONTH_STEPS: [u32; 4] = [1, 3, 6, 12];

/// The distance between two labels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Millis(i64),
    Months(u32),
}

/// One labelled moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TimeTick {
    pub(crate) at_ms: i64,
    pub(crate) label: String,
}

/// The shortest step that puts no more than `max_ticks` labels into `span_ms`.
pub(crate) fn step_for(span_ms: i64, max_ticks: usize) -> Step {
    let most = max_ticks.max(2) as i64;
    let least = span_ms.max(1) / most + 1;
    if let Some(step) = STEPS.iter().find(|step| **step >= least) {
        return Step::Millis(*step);
    }
    let months = MONTH_STEPS
        .iter()
        .find(|months| i64::from(**months) * 28 * DAY >= least)
        .unwrap_or(&12);
    Step::Months(*months)
}

/// The labelled moments between `from_ms` and `to_ms` (both included) at `step`, earliest
/// first, on round local times: a 15-minute step falls on :00, :15, :30 and :45, a day step on
/// local midnight, a week step on Mondays.
///
/// A label is the time of day ("14:05", with seconds under a minute); the first label of a day
/// and every label of a step of a day or more is the date ("Dec 11"); a month step names the
/// month, with the year in January. Across a daylight-saving change the labels after it are
/// off by the hour the clock moved.
pub(crate) fn ticks_at(from_ms: i64, to_ms: i64, step: Step, offset: OffsetFn) -> Vec<TimeTick> {
    let mut ticks = Vec::new();
    match step {
        Step::Millis(step) => {
            let shift = offset(from_ms);
            // Weeks start on Monday; day zero of Unix time was a Thursday.
            let anchor = if step >= 7 * DAY { 4 * DAY } else { 0 };
            let local_from = from_ms + shift - anchor;
            let mut local = local_from.div_euclid(step) * step;
            if local < local_from {
                local += step;
            }
            while local + anchor - shift <= to_ms && ticks.len() < 400 {
                let at_ms = local + anchor - shift;
                let clock = wall_clock(at_ms, &|_| shift);
                let midnight = clock.num_seconds_from_midnight() == 0;
                let label = if step >= DAY || midnight {
                    clock.format("%b %-d")
                } else if step < MINUTE {
                    clock.format("%H:%M:%S")
                } else {
                    clock.format("%H:%M")
                };
                ticks.push(TimeTick {
                    at_ms,
                    label: label.to_string(),
                });
                local += step;
            }
        }
        Step::Months(every) => {
            let start = wall_clock(from_ms, offset).date();
            let mut index = start.year() * 12 + start.month0() as i32;
            while ticks.len() < 400 {
                let (year, month) = (index.div_euclid(12), index.rem_euclid(12) as u32 + 1);
                let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
                    break;
                };
                let at_ms = from_wall_clock(first.and_hms_opt(0, 0, 0).unwrap_or_default(), offset);
                if at_ms > to_ms {
                    break;
                }
                if at_ms >= from_ms && (month - 1) % every == 0 {
                    let label = if month == 1 {
                        first.format("%b %Y")
                    } else {
                        first.format("%b")
                    };
                    ticks.push(TimeTick {
                        at_ms,
                        label: label.to_string(),
                    });
                }
                index += 1;
            }
        }
    }
    ticks
}

/// The labelled moments of a view: [`ticks_at`] with the step [`step_for`] picks.
pub(crate) fn time_ticks(
    from_ms: i64,
    to_ms: i64,
    max_ticks: usize,
    offset: OffsetFn,
) -> Vec<TimeTick> {
    ticks_at(from_ms, to_ms, step_for(to_ms - from_ms, max_ticks), offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-11 07:05:09 UTC, 14:05:09 in Jakarta.
    const NOW: i64 = 1_796_972_709_000;

    fn jakarta(_: i64) -> i64 {
        7 * HOUR
    }

    fn labels(span_ms: i64, max_ticks: usize) -> Vec<String> {
        time_ticks(NOW - span_ms, NOW, max_ticks, &jakarta)
            .into_iter()
            .map(|tick| tick.label)
            .collect()
    }

    #[test]
    fn every_range_from_a_minute_to_ninety_days_gets_a_few_round_labels() {
        let spans = [
            MINUTE,
            5 * MINUTE,
            15 * MINUTE,
            HOUR,
            6 * HOUR,
            DAY,
            2 * DAY,
            7 * DAY,
            30 * DAY,
            90 * DAY,
        ];
        for span in spans {
            for max_ticks in [4, 8, 12] {
                let ticks = time_ticks(NOW - span, NOW, max_ticks, &jakarta);
                assert!(
                    (2..=max_ticks).contains(&ticks.len()),
                    "{} ticks for {span} ms with at most {max_ticks}",
                    ticks.len()
                );
                assert!(ticks.windows(2).all(|pair| pair[0].at_ms < pair[1].at_ms));
                assert!(ticks
                    .iter()
                    .all(|tick| tick.at_ms >= NOW - span && tick.at_ms <= NOW));
                assert!(ticks.windows(2).all(|pair| pair[0].label != pair[1].label));
            }
        }
    }

    #[test]
    fn the_step_grows_with_the_range() {
        assert_eq!(step_for(MINUTE, 8), Step::Millis(10 * SECOND));
        assert_eq!(step_for(HOUR, 8), Step::Millis(10 * MINUTE));
        assert_eq!(step_for(DAY, 8), Step::Millis(6 * HOUR));
        assert_eq!(step_for(7 * DAY, 8), Step::Millis(DAY));
        assert_eq!(step_for(30 * DAY, 8), Step::Millis(7 * DAY));
        assert_eq!(step_for(90 * DAY, 8), Step::Millis(14 * DAY));
        assert_eq!(step_for(365 * DAY, 8), Step::Months(3));
    }

    #[test]
    fn labels_fall_on_round_local_times() {
        assert_eq!(
            labels(MINUTE, 8),
            ["14:04:10", "14:04:20", "14:04:30", "14:04:40", "14:04:50", "14:05:00"]
        );
        assert_eq!(
            labels(HOUR, 8),
            ["13:10", "13:20", "13:30", "13:40", "13:50", "14:00"]
        );
    }

    #[test]
    fn local_midnight_is_labelled_with_its_date() {
        assert_eq!(labels(DAY, 8), ["18:00", "Dec 11", "06:00", "12:00"]);
        assert_eq!(labels(2 * DAY, 4), ["Dec 10", "Dec 11"]);
    }

    #[test]
    fn weeks_start_on_monday_and_months_on_their_first_day() {
        // 2026-12-11 is a Friday; the Mondays before it are Dec 7 and Nov 30.
        assert_eq!(labels(30 * DAY, 8), ["Nov 16", "Nov 23", "Nov 30", "Dec 7"]);
        let year = ticks_at(NOW - 400 * DAY, NOW, Step::Months(3), &jakarta);
        let names: Vec<&str> = year.iter().map(|tick| tick.label.as_str()).collect();
        assert_eq!(names, ["Jan 2026", "Apr", "Jul", "Oct"]);
        assert!(year
            .iter()
            .all(|tick| wall_clock(tick.at_ms, &jakarta).day() == 1));
    }
}
