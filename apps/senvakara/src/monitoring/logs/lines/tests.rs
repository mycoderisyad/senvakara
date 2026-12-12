//! Tests of what a log line shows, which lines are kept and how they are counted.

use senvakara_app::monitoring::{Labels, Position, SourceKind, Timestamp};

use super::*;

fn utc(_: i64) -> i64 {
    0
}

pub(crate) fn line(secs: i64, level: Level, component: &str, message: &str) -> LogLine {
    LogLine {
        time: Timestamp::from_unix_secs(secs).unwrap(),
        time_inferred: false,
        labels: Labels {
            host: "vps".into(),
            app: "shop".into(),
            component: component.into(),
            kind: SourceKind::Journald,
            unit: Some("web.service".into()),
            ..Labels::default()
        },
        level,
        message: message.into(),
        truncated: false,
        position: Position::Offset(0),
    }
}

fn times(kept: &Kept) -> Vec<i64> {
    kept.lines()
        .iter()
        .map(|line| line.time.unix_secs_floor())
        .collect()
}

#[test]
fn a_line_is_shown_as_plain_text_on_one_row() {
    let hostile = "a\u{1b}[31mred\u{1b}[0m\r\nnext \u{202e}txt.exe\u{2066}";
    assert_eq!(shown(hostile, LINE_CAP), "a [31mred [0m  next  txt.exe");
    let view = row(&line(0, Level::Error, "web\n", "<b>bold</b> {{x}}"), &utc);
    assert_eq!(view.text, "<b>bold</b> {{x}}");
    assert_eq!(view.source, "web");
    assert_eq!(
        (view.level.as_str(), view.tone.as_str()),
        ("ERROR", "error")
    );
    assert_eq!(view.time, "Jan 1 00:00:00");
}

#[test]
fn a_long_line_is_cut_in_the_list_and_at_the_cap_of_the_detail() {
    let long = "x".repeat(50_000);
    let view = row(&line(0, Level::Info, "web", &long), &utc);
    assert_eq!(view.text.chars().count(), LINE_CAP);
    assert!(view.text.ends_with("..."));
    let detail = detail_text(&long);
    assert_eq!(detail.chars().count(), DETAIL_CAP + 3);
    assert!(detail.ends_with("..."));
    assert_eq!(detail_text("one\ntwo\ttab\u{7}"), "one\ntwo tab ");
}

#[test]
fn a_line_the_source_cut_says_so() {
    let mut cut = line(0, Level::Info, "web", "start of a long message");
    cut.truncated = true;
    assert_eq!(row(&cut, &utc).text, "start of a long message [cut]");
}

#[test]
fn every_level_has_a_word_and_a_line_without_one_a_dash() {
    for level in Level::ALL {
        assert!(!level_word(level).is_empty());
    }
    assert_eq!(level_word(Level::Unknown), "-");
    assert_eq!(row(&line(0, Level::Warning, "web", "m"), &utc).tone, "warn");
    assert_eq!(row(&line(0, Level::Debug, "web", "m"), &utc).tone, "faint");
    assert_eq!(row(&line(0, Level::Info, "web", "m"), &utc).tone, "");
}

#[test]
fn the_detail_names_when_how_severe_and_where_from() {
    let mut inferred = line(3_600, Level::Unknown, "web", "m");
    assert_eq!(
        detail_title(&inferred, &utc),
        "Jan 1 01:00:00  ·  vps  ·  web  ·  unit web.service"
    );
    inferred.time_inferred = true;
    inferred.level = Level::Fatal;
    assert!(detail_title(&inferred, &utc)
        .starts_with("Jan 1 01:00:00 (time of the line before)  ·  FATAL"));
}

#[test]
fn pages_in_the_order_of_time_are_added_at_the_end() {
    let mut kept = Kept::default();
    let first = vec![
        line(1, Level::Info, "web", "a"),
        line(2, Level::Info, "web", "b"),
    ];
    assert_eq!(kept.merge(first), Added::Appended(2));
    assert_eq!(
        kept.merge(vec![line(2, Level::Info, "web", "c")]),
        Added::Appended(1)
    );
    assert_eq!(times(&kept), [1, 2, 2]);
    assert_eq!(kept.merge(Vec::new()), Added::Nothing);
}

#[test]
fn a_continued_search_adds_older_lines_in_order_and_no_line_twice() {
    let mut kept = Kept::default();
    kept.merge(vec![
        line(10, Level::Info, "web", "new"),
        line(11, Level::Info, "db", "new"),
    ]);
    // The continuation reads `db` again and brings the older lines of `web`.
    let again = vec![
        line(5, Level::Info, "web", "old"),
        line(11, Level::Info, "db", "new"),
    ];
    assert_eq!(kept.merge(again), Added::Rewritten);
    assert_eq!(times(&kept), [5, 10, 11]);
    assert_eq!(
        kept.merge(vec![line(11, Level::Info, "db", "new")]),
        Added::Nothing
    );
}

#[test]
fn a_search_keeps_the_newest_lines_within_its_limit() {
    let mut kept = Kept::default();
    let many: Vec<LogLine> = (0..KEEP_MAX as i64 + 5)
        .map(|secs| line(secs, Level::Info, "web", &format!("line {secs}")))
        .collect();
    assert_eq!(kept.merge(many), Added::Rewritten);
    assert_eq!(kept.lines().len(), KEEP_MAX);
    assert_eq!(kept.lines()[0].time.unix_secs_floor(), 5);
}

#[test]
fn a_tail_drops_its_oldest_lines_and_keeps_repeated_ones() {
    let mut kept = Kept::default();
    let same = |count: usize| vec![line(1, Level::Info, "web", "tick"); count];
    assert_eq!(kept.follow(same(TAIL_KEEP)), 0);
    assert_eq!(kept.follow(same(7)), 7);
    assert_eq!(kept.lines().len(), TAIL_KEEP);
    kept.clear();
    assert!(kept.lines().is_empty());
}

#[test]
fn the_count_over_time_has_a_line_per_level_that_occurs() {
    let histogram = HistogramView {
        start: Timestamp::from_unix_secs(100).unwrap(),
        bucket_nanos: 60_000_000_000,
        levels: Level::ALL.to_vec(),
        counts: vec![vec![0, 0, 3, 0, 1, 0, 0], vec![0, 0, 0, 0, 2, 0, 4]],
    };
    let series = Counts::of_histogram(&histogram).series();
    let labels: Vec<&str> = series.iter().map(|series| series.label.as_str()).collect();
    assert_eq!(labels, ["Info", "Error", "No level"]);
    assert_eq!(series[1].points, [(100_000, 1.0), (160_000, 2.0)]);
    assert_eq!(series[1].interval_ms, 60_000);
    assert_eq!(series[1].colour, Level::Error.index());
    assert!(Counts::default().series().is_empty());
}

#[test]
fn lines_counted_here_fall_into_the_piece_of_their_time() {
    let lines = [
        line(0, Level::Error, "web", "a"),
        line(59, Level::Error, "web", "b"),
        line(60, Level::Error, "web", "c"),
        // Outside the range: not counted.
        line(-5, Level::Error, "web", "d"),
        line(3_600, Level::Error, "web", "e"),
    ];
    let series = Counts::of_lines(&lines, 0, 3_600_000).series();
    assert_eq!(series.len(), 1);
    assert_eq!(series[0].points.len(), 60);
    assert_eq!(series[0].points[0], (0, 2.0));
    assert_eq!(series[0].points[1], (60_000, 1.0));
    let total: f64 = series[0].points.iter().map(|point| point.1).sum();
    assert_eq!(total, 3.0);
}
