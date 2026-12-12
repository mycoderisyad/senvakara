use super::*;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const NOW: i64 = 1_796_972_709_000;

fn hour() -> TimeRange {
    TimeRange::new(NOW, HOUR)
}

#[test]
fn a_new_range_is_live_and_ends_now() {
    let range = hour();
    assert!(range.is_live());
    assert_eq!((range.start_ms(), range.end_ms()), (NOW - HOUR, NOW));
    assert_eq!(range.preset_s(), Some(3_600));
}

#[test]
fn a_live_range_follows_the_clock_and_keeps_its_length() {
    let mut range = hour();
    let ticked = range.tick(NOW + 5_000);
    assert!(ticked.moved);
    assert_eq!(
        (range.start_ms(), range.end_ms()),
        (NOW + 5_000 - HOUR, NOW + 5_000)
    );
    assert!(!range.tick(NOW + 5_000).moved, "the same moment again");
}

#[test]
fn a_paused_range_stays_where_it_is_when_the_clock_moves() {
    let mut range = hour();
    assert!(range.pan(-10 * MINUTE));
    assert!(!range.is_live());
    let before = (range.start_ms(), range.end_ms());
    let ticked = range.tick(NOW + 30_000);
    assert_eq!(ticked, Ticked::default());
    assert_eq!((range.start_ms(), range.end_ms()), before);
    assert_eq!(
        range.preset_s(),
        None,
        "a paused hour is not the 1 h preset"
    );
}

#[test]
fn auto_refresh_is_due_once_per_interval_and_only_while_live() {
    let mut range = hour();
    range.set_refresh(true, 10);
    assert!(!range.tick(NOW + 9_000).refresh);
    assert!(range.tick(NOW + 10_000).refresh);
    assert!(!range.tick(NOW + 11_000).refresh);
    assert!(range.tick(NOW + 20_000).refresh);

    range.set_refresh(false, 10);
    assert!(!range.tick(NOW + 60_000).refresh, "auto refresh is off");

    range.set_refresh(true, 5);
    range.pan(-MINUTE);
    assert!(
        !range.tick(NOW + 120_000).refresh,
        "the past does not change"
    );
    assert_eq!(range.refresh(), (true, 5));
}

#[test]
fn a_pan_cannot_pass_now() {
    let mut range = hour();
    assert!(!range.pan(10 * MINUTE), "a live range is already at now");
    assert!(range.is_live());
    assert!(!range.can_pan(1));

    range.pan(-20 * MINUTE);
    assert!(range.can_pan(1));
    assert!(range.pan(45 * MINUTE));
    assert_eq!((range.start_ms(), range.end_ms()), (NOW - HOUR, NOW));
    assert!(
        !range.is_live(),
        "reaching now by a pan does not resume live"
    );
}

#[test]
fn a_pan_cannot_pass_the_oldest_data() {
    let mut range = hour();
    range.set_oldest(Some(NOW - 3 * HOUR));
    assert!(range.can_pan(-1));
    assert!(range.pan(-10 * HOUR));
    assert_eq!(
        (range.start_ms(), range.end_ms()),
        (NOW - 3 * HOUR, NOW - 2 * HOUR)
    );
    assert!(!range.can_pan(-1));
    assert!(!range.pan(-MINUTE));

    let mut unknown = hour();
    assert!(
        unknown.pan(-1_000 * HOUR),
        "no known start: the pan is free"
    );
    assert_eq!(unknown.span_ms(), HOUR);
}

#[test]
fn a_drag_zooms_to_the_marked_stretch_and_pauses() {
    let mut range = hour();
    assert!(range.zoom_to(NOW - 20 * MINUTE, NOW - 40 * MINUTE));
    assert!(!range.is_live());
    assert_eq!(
        (range.start_ms(), range.end_ms()),
        (NOW - 40 * MINUTE, NOW - 20 * MINUTE)
    );
}

#[test]
fn a_drag_too_short_or_into_the_future_is_brought_inside_the_bounds() {
    let mut range = hour();
    range.zoom_to(NOW - 30 * MINUTE, NOW - 30 * MINUTE + 2_000);
    assert_eq!(range.span_ms(), MIN_SPAN_MS);
    assert_eq!(
        range.start_ms() + range.span_ms() / 2,
        NOW - 30 * MINUTE + 1_000
    );

    let mut late = hour();
    late.zoom_to(NOW - MINUTE, NOW + 10 * MINUTE);
    assert_eq!(late.end_ms(), NOW);
    assert_eq!(late.span_ms(), 11 * MINUTE);
}

#[test]
fn a_live_zoom_keeps_now_at_the_edge_and_a_paused_one_keeps_its_middle() {
    let mut live = hour();
    assert!(live.zoom(0.5));
    assert!(live.is_live());
    assert_eq!((live.start_ms(), live.end_ms()), (NOW - 30 * MINUTE, NOW));

    let mut paused = TimeRange::new(NOW, HOUR);
    paused.pan(-4 * HOUR);
    let middle = paused.start_ms() + HOUR / 2;
    assert!(paused.zoom(2.0));
    assert_eq!(paused.span_ms(), 2 * HOUR);
    assert_eq!(paused.start_ms() + HOUR, middle);
}

#[test]
fn a_zoom_stops_at_the_shortest_span_at_now_and_at_the_oldest_data() {
    let mut range = hour();
    for _ in 0..40 {
        range.zoom(0.5);
    }
    assert_eq!(range.span_ms(), MIN_SPAN_MS);
    assert!(!range.zoom(0.5));
    assert!(!range.zoom(f64::NAN) && !range.zoom(0.0));

    let mut bounded = hour();
    bounded.set_oldest(Some(NOW - 3 * HOUR));
    bounded.pan(-30 * MINUTE);
    for _ in 0..10 {
        bounded.zoom(2.0);
    }
    assert_eq!(
        (bounded.start_ms(), bounded.end_ms()),
        (NOW - 3 * HOUR, NOW)
    );
}

#[test]
fn back_to_live_follows_now_again_with_the_same_length() {
    let mut range = hour();
    range.zoom_to(NOW - 50 * MINUTE, NOW - 35 * MINUTE);
    range.tick(NOW + MINUTE);
    range.back_to_live();
    assert!(range.is_live());
    assert_eq!(
        (range.start_ms(), range.end_ms()),
        (NOW + MINUTE - 15 * MINUTE, NOW + MINUTE)
    );
    assert_eq!(range.preset_s(), Some(900));
}

#[test]
fn a_preset_may_start_before_the_oldest_data_and_a_pan_then_only_goes_forward() {
    let mut range = hour();
    range.set_oldest(Some(NOW - 2 * HOUR));
    range.preset(24 * HOUR);
    assert_eq!(range.start_ms(), NOW - 24 * HOUR);
    assert!(!range.can_pan(-1));
    assert!(!range.pan(-HOUR));
    assert!(range.is_live());
}

#[test]
fn an_absolute_range_is_shown_as_typed_and_cut_at_now() {
    let mut range = hour();
    assert_eq!(range.absolute(NOW - 5 * HOUR, NOW - 2 * HOUR), Ok(()));
    assert!(!range.is_live());
    assert_eq!(
        (range.start_ms(), range.end_ms()),
        (NOW - 5 * HOUR, NOW - 2 * HOUR)
    );
    assert_eq!(range.absolute(NOW - HOUR, NOW + HOUR), Ok(()));
    assert_eq!(range.end_ms(), NOW);
}

#[test]
fn an_absolute_range_that_cannot_be_shown_says_why_and_changes_nothing() {
    let mut range = hour();
    let before = range.clone();
    let cases = [
        (NOW - HOUR, NOW - 2 * HOUR, "before the end"),
        (NOW + HOUR, NOW + 2 * HOUR, "future"),
        (NOW - HOUR, NOW - HOUR + 3_000, "at least 10 seconds"),
        (NOW - 500 * 24 * HOUR, NOW, "at most 400 days"),
    ];
    for (from, to, word) in cases {
        let problem = range.absolute(from, to).expect_err(word);
        assert!(problem.contains(word), "{problem}");
        assert_eq!(range, before);
    }
}

#[test]
fn a_clock_set_back_pulls_a_paused_range_inside_now() {
    let mut range = hour();
    range.pan(-MINUTE);
    let ticked = range.tick(NOW - 30 * MINUTE);
    assert!(ticked.moved);
    assert_eq!(range.end_ms(), NOW - 30 * MINUTE);
    assert_eq!(range.span_ms(), HOUR);
}
