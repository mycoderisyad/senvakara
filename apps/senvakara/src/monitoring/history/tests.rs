use senvakara_app::monitoring::HistoryPoint;

use super::*;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const NOW: i64 = 1_796_972_709_000;

fn point(ts: i64, mean: f64) -> HistoryPoint {
    HistoryPoint {
        ts,
        min: mean,
        max: mean,
        mean,
        count: 1,
    }
}

fn series(signal: &str, step_secs: u32, points: Vec<HistoryPoint>) -> HistorySeries {
    HistorySeries {
        signal: signal.into(),
        series: format!("unit:web.service/{signal}"),
        unit: None,
        tier: Some("1m".into()),
        step_secs,
        points,
        problem: None,
    }
}

fn view(series: Vec<HistorySeries>) -> HistoryView {
    HistoryView {
        host_id: "h1".into(),
        from: 1_000,
        to: 2_000,
        series,
        unavailable: None,
    }
}

#[test]
fn history_ends_where_the_live_window_starts_so_no_moment_is_drawn_twice() {
    let history = [(1_000, 1.0), (2_000, 2.0), (3_000, 3.0), (4_000, 4.0)];
    let live = [(3_000, 30.0), (3_500, 35.0)];
    assert_eq!(
        join(&history, &live),
        [(1_000, 1.0), (2_000, 2.0), (3_000, 30.0), (3_500, 35.0)]
    );
    // The joined line is still sorted by time, each moment once.
    let joined = join(&history, &live);
    assert!(joined.windows(2).all(|pair| pair[0].0 < pair[1].0));
}

#[test]
fn history_alone_or_live_alone_is_the_whole_line() {
    let history = [(1_000, 1.0), (2_000, 2.0)];
    assert_eq!(join(&history, &[]), history);
    assert_eq!(join(&[], &[(5_000, 5.0)]), [(5_000, 5.0)]);
    // History that only starts after the first live sample adds nothing.
    assert_eq!(join(&[(9_000, 9.0)], &[(5_000, 5.0)]), [(5_000, 5.0)]);
}

#[test]
fn a_live_sample_that_is_missing_still_ends_the_history_before_it() {
    let joined = join(&[(1_000, 1.0), (6_000, 6.0)], &[(5_000, f64::NAN)]);
    assert_eq!(joined.len(), 2);
    assert_eq!(joined[0], (1_000, 1.0));
    assert!(joined[1].1.is_nan());
}

#[test]
fn the_joined_line_takes_the_coarser_step_so_roll_ups_are_no_gaps() {
    let held = Held::of(&view(vec![series(
        "cpu.percent",
        60,
        vec![point(1_000, 10.0), point(1_060, 20.0)],
    )]));
    assert_eq!(held.step_ms, 60_000);
    let mut line = Series {
        label: "CPU".into(),
        colour: 0,
        interval_ms: 5_000,
        points: vec![(1_100_000, 30.0)],
    };
    held.extend(Signal::Cpu, &mut line);
    assert_eq!(line.interval_ms, 60_000);
    assert_eq!(
        line.points,
        [(1_000_000, 10.0), (1_060_000, 20.0), (1_100_000, 30.0)]
    );
    // A signal the answer does not hold leaves the live line as it is.
    let mut other = Series {
        interval_ms: 5_000,
        points: vec![(1_100_000, 3.0)],
        ..Series::default()
    };
    held.extend(Signal::Pids, &mut other);
    assert_eq!((other.interval_ms, other.points.len()), (5_000, 1));
}

#[test]
fn points_are_sorted_in_milliseconds_and_a_value_that_is_no_number_is_left_out() {
    let read = series(
        "memory.used",
        15,
        vec![
            point(30, 3.0),
            point(15, 1.0),
            point(30, 4.0),
            point(45, f64::NAN),
        ],
    );
    assert_eq!(points_of(&read), [(15_000, 1.0), (30_000, 3.0)]);
}

#[test]
fn nothing_is_read_while_the_live_window_covers_the_range() {
    let window = (NOW - 3 * HOUR, NOW);
    assert_eq!(
        wanted((NOW - 15 * MINUTE, NOW), NOW, Some(NOW - HOUR), 5_000),
        None
    );
    // The section just opened: the live window holds a minute, the range an hour.
    assert_eq!(
        wanted((NOW - HOUR, NOW), NOW, Some(NOW - MINUTE), 5_000),
        Some((NOW - HOUR, NOW))
    );
    assert_eq!(wanted(window, NOW, None, 5_000), Some(window));
}

#[test]
fn a_read_stops_at_now_and_at_what_the_agent_keeps() {
    let (from, to) = wanted((NOW - 400 * DAY, NOW + HOUR), NOW, None, 5_000).unwrap();
    assert_eq!((from, to), (NOW - REACH_MS, NOW));
    assert!(to - from <= 180 * DAY);
    // A stretch that lies in the future, or is empty, asks for nothing.
    assert_eq!(wanted((NOW + HOUR, NOW + DAY), NOW, None, 5_000), None);
    assert_eq!(wanted((NOW, NOW), NOW, None, 5_000), None);
}

#[test]
fn what_is_held_is_not_read_again_until_the_range_leaves_it() {
    let held = Held {
        from_ms: NOW - DAY,
        to_ms: NOW,
        step_ms: MINUTE,
        lines: Vec::new(),
    };
    let live_oldest = Some(NOW - 10 * MINUTE);
    // Later, the range moved on by a few minutes: the live window covers the new end.
    let later = NOW + 20 * MINUTE;
    assert!(covers(&held, (later - DAY, later), live_oldest));
    // The live window lost what the history does not have yet: read again.
    assert!(!covers(
        &held,
        (later - DAY, later),
        Some(NOW + 10 * MINUTE)
    ));
    // A pan back in time leaves what is held.
    assert!(!covers(&held, (NOW - 3 * DAY, NOW - 2 * DAY), live_oldest));
    // No live sample at all: the history has to reach the end of the range itself.
    assert!(covers(&held, (NOW - DAY, NOW), None));
    assert!(!covers(&held, (later - DAY, later + HOUR), None));
}

#[test]
fn the_note_says_what_the_charts_hold_and_why_history_is_missing() {
    let with_agent = note(5, &Reach::Available, "");
    assert!(with_agent.contains("up to 180 days"), "{with_agent}");
    assert!(with_agent.contains("read every 5 s"), "{with_agent}");
    let without = note(
        5,
        &Reach::Unavailable("Install the agent on web-01".into()),
        "",
    );
    assert!(
        without.ends_with("Longer ranges are off: Install the agent on web-01."),
        "{without}"
    );
    let checking = note(0, &Reach::Unknown, "");
    assert!(
        checking.ends_with("Checking whether this host keeps history."),
        "{checking}"
    );
    let failed = note(5, &Reach::Available, "The agent took too long");
    assert!(
        failed.ends_with("History could not be read: The agent took too long."),
        "{failed}"
    );
}

#[test]
fn a_reset_forgets_what_was_read_and_makes_an_older_answer_stale() {
    let history = History::default();
    *history.reach.borrow_mut() = Reach::Available;
    *history.held.borrow_mut() = Some(Held::default());
    *history.problem.borrow_mut() = "x".into();
    let before = history.request.get();
    history.reset();
    assert_eq!(history.reach(), Reach::Unknown);
    assert!(history.held.borrow().is_none());
    assert_eq!(history.problem(), "");
    assert!(history.request.get() > before);
}

#[test]
fn a_stretch_whose_read_failed_is_not_asked_again_until_the_range_really_moves() {
    let failed = (NOW - DAY, NOW);
    // A live range a few seconds later is the same question.
    assert!(same_stretch(failed, (NOW - DAY + 5_000, NOW + 5_000)));
    // Another preset, or a pan of an hour, is a new one.
    assert!(!same_stretch(failed, (NOW - 7 * DAY, NOW)));
    assert!(!same_stretch(failed, (NOW - DAY - HOUR, NOW - HOUR)));
}
