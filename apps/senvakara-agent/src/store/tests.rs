use std::path::PathBuf;

use senvakara_monitor_core::model::Unit;
use senvakara_monitor_core::protocol::{Point, SeriesReadParams, TierChoice};
use serde_json::json;

use super::*;

/// A start on a quarter-hour boundary, in 2027 (a multiple of 900).
const T0: i64 = 1_800_000_000;

fn options(sample_interval_secs: u32) -> StoreOptions {
    StoreOptions {
        sample_interval_secs,
        ..StoreOptions::default()
    }
}

fn tick(ts: i64, pairs: &[(&str, i64)]) -> Tick {
    Tick {
        ts,
        samples: pairs.iter().map(|(n, v)| Sample::new(*n, *v)).collect(),
    }
}

fn read(store: &Store, name: &str, tier: TierChoice, from: i64, to: i64) -> Vec<Point> {
    let params = SeriesReadParams {
        name: name.into(),
        from,
        to,
        tier,
    };
    let plan = store.plan_read(&params).unwrap();
    let (mut points, mut after) = (Vec::new(), None);
    loop {
        let page = store.read_page(&plan, after, 7).unwrap();
        points.extend(page.points);
        match page.next {
            Some(next) => after = Some(next),
            None => return points,
        }
    }
}

/// A store file in the temp directory, removed with its WAL on drop.
struct TempDb(PathBuf);

impl TempDb {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let path = std::env::temp_dir().join(format!(
            "senvakara-agent-{tag}-{}-{nanos}.db",
            std::process::id()
        ));
        Self(path)
    }

    fn side(&self, suffix: &str) -> PathBuf {
        PathBuf::from(format!("{}{suffix}", self.0.display()))
    }

    /// The database file and its write-ahead log, as the file system
    /// counts them.
    fn bytes_on_disk(&self) -> u64 {
        let size = |path: PathBuf| std::fs::metadata(path).map_or(0, |m| m.len());
        size(self.0.clone()) + size(self.side("-wal"))
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(self.side(suffix));
        }
    }
}

/// Writes `series` series every `interval` seconds for `days` days from
/// `start`, an hour per transaction with `maintain` after each, and calls
/// `check` after each hour. Values mix large gauges, bursty counters and
/// small gauges, as the spike's collector produced.
fn simulate(
    store: &mut Store,
    series: usize,
    days: i64,
    interval: i64,
    mut check: impl FnMut(&Store, i64, &MaintainReport),
) -> i64 {
    let names: Vec<String> = (0..series).map(|i| format!("sim.series.{i:03}")).collect();
    let mut values: Vec<i64> = (0..series).map(|i| 2_000_000_000 - i as i64).collect();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut ts = T0;
    let end = T0 + days * DAY;
    while ts < end {
        let mut ticks = Vec::with_capacity((HOUR / interval) as usize);
        for _ in 0..HOUR / interval {
            let mut samples = Vec::with_capacity(series);
            for (i, name) in names.iter().enumerate() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let value = match i % 3 {
                    0 => {
                        values[i] += (seed % 2_000_001) as i64 - 1_000_000;
                        values[i]
                    }
                    1 if seed.is_multiple_of(16) => (seed % 50_000) as i64,
                    1 => 0,
                    _ => (seed % 10_000) as i64,
                };
                samples.push(Sample::new(name.as_str(), value));
            }
            ticks.push(Tick { ts, samples });
            ts += interval;
        }
        store.insert(&ticks).unwrap();
        let report = store.maintain(ts).unwrap();
        check(store, ts, &report);
    }
    ts
}

#[test]
fn a_new_store_uses_16_kib_pages_incremental_vacuum_and_wal() {
    let db = TempDb::new("pragmas");
    let store = Store::open(&db.0, options(15)).unwrap();
    let get = |name: &str| -> String {
        store
            .conn
            .pragma_query_value(None, name, |r| r.get::<_, rusqlite::types::Value>(0))
            .map(|v| format!("{v:?}"))
            .unwrap()
    };
    assert_eq!(get("page_size"), "Integer(16384)");
    assert_eq!(get("auto_vacuum"), "Integer(2)");
    assert_eq!(get("journal_mode"), "Text(\"wal\")");
    assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len() as u32);
}

#[test]
fn a_minute_roll_up_keeps_min_max_mean_and_count() {
    let mut store = Store::open_in_memory(options(15)).unwrap();
    let values = [4, -2, 10, 0];
    let ticks: Vec<Tick> = values
        .iter()
        .enumerate()
        .map(|(i, v)| tick(T0 + 15 * i as i64, &[("a", *v), ("b", 1)]))
        .collect();
    store.insert(&ticks).unwrap();
    // Only two samples in the second minute: a gap shows in the count.
    store
        .insert(&[tick(T0 + 60, &[("a", 7)]), tick(T0 + 90, &[("a", 8)])])
        .unwrap();
    let report = store.maintain(T0 + 120).unwrap();
    assert_eq!(report.minutes_rolled, 2);

    let points = read(&store, "a", TierChoice::Minute, T0, T0 + 3_600);
    assert_eq!(points.len(), 2);
    let first = points[0];
    assert_eq!(
        (first.ts, first.min, first.max, first.count),
        (T0, -2, 10, 4)
    );
    assert_eq!(first.mean, 3.0);
    let second = points[1];
    assert_eq!(
        (second.min, second.max, second.count, second.mean),
        (7, 8, 2, 7.5)
    );
    assert_eq!(
        read(&store, "b", TierChoice::Minute, T0, T0 + 3_600).len(),
        1
    );
}

#[test]
fn a_quarter_roll_up_weights_minutes_by_their_sample_count() {
    let mut store = Store::open_in_memory(options(15)).unwrap();
    // Minute 0: four samples of 10. Minute 1: one sample of 0, then
    // nothing for the rest of the quarter.
    let mut ticks: Vec<Tick> = (0..4).map(|i| tick(T0 + 15 * i, &[("a", 10)])).collect();
    ticks.push(tick(T0 + 60, &[("a", 0)]));
    store.insert(&ticks).unwrap();
    store.maintain(T0 + 899).unwrap();
    assert!(read(&store, "a", TierChoice::QuarterHour, T0, T0 + 900).is_empty());
    let report = store.maintain(T0 + 900).unwrap();
    assert_eq!(report.quarters_rolled, 1);
    let points = read(&store, "a", TierChoice::QuarterHour, T0, T0 + 900);
    assert_eq!(points.len(), 1);
    // Mean of the five samples (40 / 5), not of the two minutes (5).
    assert_eq!((points[0].min, points[0].max, points[0].count), (0, 10, 5));
    assert_eq!(points[0].mean, 8.0);
}

#[test]
fn an_open_minute_is_not_rolled_up_until_it_closes() {
    let mut store = Store::open_in_memory(options(15)).unwrap();
    store
        .insert(&[tick(T0, &[("a", 1)]), tick(T0 + 15, &[("a", 3)])])
        .unwrap();
    assert_eq!(store.maintain(T0 + 59).unwrap().minutes_rolled, 0);
    store.insert(&[tick(T0 + 30, &[("a", 5)])]).unwrap();
    assert_eq!(store.maintain(T0 + 60).unwrap().minutes_rolled, 1);
    let points = read(&store, "a", TierChoice::Minute, T0, T0);
    assert_eq!((points[0].count, points[0].mean), (3, 3.0));
    // Nothing is rolled twice.
    assert_eq!(store.maintain(T0 + 61).unwrap().minutes_rolled, 0);
}

#[test]
fn roll_up_progress_survives_a_restart() {
    let db = TempDb::new("restart");
    {
        let mut store = Store::open(&db.0, options(15)).unwrap();
        store.insert(&[tick(T0, &[("a", 1)])]).unwrap();
        store.maintain(T0 + 60).unwrap();
    }
    let mut store = Store::open(&db.0, options(15)).unwrap();
    assert_eq!(store.series_count(), 1);
    store.insert(&[tick(T0 + 60, &[("a", 2)])]).unwrap();
    assert_eq!(store.maintain(T0 + 120).unwrap().minutes_rolled, 1);
    assert_eq!(store.rows(Tier::Minute).unwrap(), 2);
}

#[test]
fn two_writes_for_one_timestamp_share_its_row_and_the_later_value_wins() {
    let mut store = Store::open_in_memory(options(15)).unwrap();
    store
        .insert(&[tick(T0, &[("a", 1), ("b", 2), ("a", 3)])])
        .unwrap();
    store.insert(&[tick(T0, &[("c", 4), ("b", 5)])]).unwrap();
    assert_eq!(store.rows(Tier::Raw).unwrap(), 1);
    let value = |name| read(&store, name, TierChoice::Raw, T0, T0)[0].max;
    assert_eq!((value("a"), value("b"), value("c")), (3, 5, 4));
}

#[test]
fn bad_names_and_names_beyond_the_series_cap_are_refused() {
    let mut store = Store::open_in_memory(StoreOptions {
        max_series: 3,
        ..options(15)
    })
    .unwrap();
    let long = "x".repeat(MAX_NAME_LEN + 1);
    let report = store
        .insert(&[tick(
            T0,
            &[("", 1), ("bad\nname", 1), (long.as_str(), 1), ("a", 1)],
        )])
        .unwrap();
    assert_eq!((report.stored, report.refused), (1, 3));
    let report = store
        .insert(&[tick(T0 + 15, &[("b", 1), ("c", 1), ("d", 1), ("a", 2)])])
        .unwrap();
    assert_eq!((report.stored, report.refused), (3, 1));
    assert_eq!(store.series_count(), 3);
}

#[test]
fn silent_series_are_forgotten_and_their_ids_are_never_reused() {
    let mut store = Store::open_in_memory(options(15)).unwrap();
    store
        .insert(&[tick(T0, &[("old", 1), ("live", 1)])])
        .unwrap();
    let later = T0 + QUARTER.keep + DAY;
    store.insert(&[tick(later, &[("live", 2)])]).unwrap();
    let report = store.maintain(later + 60).unwrap();
    assert_eq!(report.series_forgotten, 1);
    let names: Vec<String> = store
        .series()
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names, ["live"]);
    store.insert(&[tick(later + 60, &[("new", 9)])]).unwrap();
    let new_id = store.series_id("new").unwrap();
    assert_eq!(new_id, 3);
    assert!(matches!(
        store.plan_read(&SeriesReadParams {
            name: "old".into(),
            from: T0,
            to: later,
            tier: TierChoice::Auto
        }),
        Err(StoreError::UnknownSeries(name)) if name == "old"
    ));
}

#[test]
fn many_new_names_push_out_the_longest_silent_series() {
    let mut store = Store::open_in_memory(StoreOptions {
        max_series: 100,
        ..options(15)
    })
    .unwrap();
    let names: Vec<String> = (0..100).map(|i| format!("session-{i}.scope")).collect();
    let samples: Vec<(&str, i64)> = names.iter().map(|n| (n.as_str(), 1)).collect();
    store.insert(&[tick(T0, &samples)]).unwrap();
    store
        .insert(&[tick(T0 + 2 * HOUR, &[("session-0.scope", 1)])])
        .unwrap();
    let report = store.maintain(T0 + 2 * HOUR + 60).unwrap();
    assert_eq!(report.series_forgotten, 10);
    assert_eq!(store.series_count(), 90);
    assert!(
        store.series_id("session-0.scope").is_ok(),
        "the live one stays"
    );
}

#[test]
fn auto_picks_the_finest_tier_that_reaches_back_to_from() {
    let mut store = Store::open_in_memory(options(60)).unwrap();
    let now = simulate(&mut store, 2, 20, 60, |_, _, _| {});
    let params = |from| SeriesReadParams {
        name: "sim.series.000".into(),
        from,
        to: now,
        tier: TierChoice::Auto,
    };
    let tier = |from| store.plan_read(&params(from)).unwrap().tier();
    assert_eq!(tier(now - HOUR), Tier::Raw);
    assert_eq!(tier(now - 3 * DAY), Tier::Minute);
    assert_eq!(tier(now - 15 * DAY), Tier::QuarterHour);
    // Before anything was stored: the tier that reaches back furthest.
    assert_eq!(tier(T0 - DAY), Tier::QuarterHour);
    let plan = store.plan_read(&params(now - HOUR)).unwrap();
    assert_eq!(plan.step_secs(), 60);
}

#[test]
fn a_damaged_row_is_skipped_by_roll_up_and_read() {
    let mut store = Store::open_in_memory(options(15)).unwrap();
    store
        .insert(&[tick(T0, &[("a", 1)]), tick(T0 + 15, &[("a", 3)])])
        .unwrap();
    store
        .conn
        .execute("INSERT INTO raw (ts, v) VALUES (?1, x'00ff')", [T0 + 30])
        .unwrap();
    let report = store.maintain(T0 + 60).unwrap();
    assert_eq!(report.damaged_rows, 1);
    assert_eq!(read(&store, "a", TierChoice::Raw, T0, T0 + 59).len(), 2);
    let minute = read(&store, "a", TierChoice::Minute, T0, T0);
    assert_eq!(minute[0].count, 2);
}

#[test]
fn events_come_back_after_their_cursor() {
    let mut store = Store::open_in_memory(options(15)).unwrap();
    assert_eq!(store.events_since(0, 10).unwrap().next_cursor, 0);
    for i in 0..5 {
        store
            .append_event(T0 + i, "rule.firing", &json!({ "n": i }))
            .unwrap();
    }
    let page = store.events_since(0, 3).unwrap();
    assert_eq!(page.events.len(), 3);
    assert_eq!(page.next_cursor, 3);
    let page = store.events_since(page.next_cursor, 3).unwrap();
    assert_eq!(page.events[1].body, json!({ "n": 4 }));
    assert!(store
        .events_since(page.next_cursor, 3)
        .unwrap()
        .events
        .is_empty());
}

#[test]
fn tiers_hold_their_documented_ranges_over_200_days() {
    let mut store = Store::open_in_memory(options(60)).unwrap();
    let now = simulate(&mut store, 5, 200, 60, |_, _, report| {
        assert_eq!(report.rows_dropped_for_cap, 0);
    });
    let span = |tier| store.span(tier).unwrap().unwrap();
    let (raw_old, raw_new) = span(Tier::Raw);
    assert!(
        raw_old >= now - RAW.keep && raw_old <= now - RAW.keep + 60,
        "raw from {raw_old}"
    );
    assert_eq!(raw_new, now - 60);
    let (minute_old, minute_new) = span(Tier::Minute);
    assert!(minute_old >= now - MINUTE.keep && minute_old <= now - MINUTE.keep + 60);
    assert_eq!(minute_new, now - 60);
    let (quarter_old, quarter_new) = span(Tier::QuarterHour);
    assert!(quarter_old >= now - QUARTER.keep && quarter_old <= now - QUARTER.keep + 900);
    assert_eq!(quarter_new, now - 900);
    assert_eq!(store.rows(Tier::Raw).unwrap(), 48 * 60);
    assert_eq!(store.rows(Tier::QuarterHour).unwrap(), 180 * 96);
}

/// What a run of [`simulate`] under a disk cap saw.
struct CapRun {
    now: i64,
    capped: u64,
    largest: u64,
    store: Store,
    _db: TempDb,
}

/// Simulates `series` series every minute for `days` days under `cap`
/// bytes, checking after every hour that the files on disk stay within it.
fn run_under_cap(tag: &str, series: usize, days: i64, cap: u64) -> CapRun {
    let db = TempDb::new(tag);
    let mut store = Store::open(
        &db.0,
        StoreOptions {
            cap_bytes: cap,
            ..options(60)
        },
    )
    .unwrap();
    // No fsync per checkpoint: it changes durability, not sizes, and keeps
    // thousands of simulated hours fast.
    store
        .conn
        .pragma_update(None, "synchronous", "OFF")
        .unwrap();
    let mut largest = 0;
    let mut capped = 0;
    let now = simulate(&mut store, series, days, 60, |_, _, report| {
        assert!(!report.over_cap);
        capped += report.rows_dropped_for_cap;
        let on_disk = db.bytes_on_disk();
        largest = largest.max(on_disk);
        assert!(on_disk <= cap, "{on_disk} bytes on disk");
    });
    CapRun {
        now,
        capped,
        largest,
        store,
        _db: db,
    }
}

/// The fast form of the cap test below: fewer series and days under a
/// smaller cap, so it runs with every `cargo test`.
#[test]
fn forty_series_for_three_weeks_stay_under_a_four_mib_cap() {
    const CAP: u64 = 4 * 1024 * 1024;
    let run = run_under_cap("cap-fast", 40, 21, CAP);
    assert!(run.capped > 0, "the cap was reached");
    assert!(
        run.largest > CAP / 2,
        "grew towards the cap: {}",
        run.largest
    );
    let (raw_old, _) = run.store.span(Tier::Raw).unwrap().unwrap();
    assert!(raw_old <= run.now - RAW.keep + 60, "raw from {raw_old}");
    let (minute_old, _) = run.store.span(Tier::Minute).unwrap().unwrap();
    assert!(minute_old > run.now - 14 * DAY, "1 min from {minute_old}");
    assert_eq!(run.store.series_count(), 40);
}

/// Takes over two minutes in a debug build, so it runs only when asked:
/// `cargo test -p senvakara-agent -- --ignored two_hundred_series`.
#[test]
#[ignore = "slow: about two minutes in a debug build"]
fn two_hundred_series_for_two_hundred_days_stay_under_a_small_cap() {
    const CAP: u64 = 16 * 1024 * 1024;
    let run = run_under_cap("cap", 200, 200, CAP);
    let now = run.now;
    assert!(run.capped > 0, "the cap was reached");
    assert!(
        run.largest > CAP / 2,
        "the store grew towards the cap: {}",
        run.largest
    );
    let store = &run.store;
    // The last 48 h at full resolution are kept whole.
    let (raw_old, _) = store.span(Tier::Raw).unwrap().unwrap();
    assert!(raw_old <= now - RAW.keep + 60, "raw from {raw_old}");
    // The cap cut the 1 min tier far below its 14 days, and the 15 min
    // tier below its 180 days but not below two weeks.
    let (minute_old, _) = store.span(Tier::Minute).unwrap().unwrap();
    assert!(minute_old > now - 3 * DAY, "1 min from {minute_old}");
    let (quarter_old, _) = store.span(Tier::QuarterHour).unwrap().unwrap();
    assert!(quarter_old <= now - 14 * DAY, "15 min from {quarter_old}");
    assert!(quarter_old > now - QUARTER.keep);
    assert_eq!(store.series_count(), 200);
}

#[test]
fn an_event_told_once_is_recorded_once_per_store() {
    let mut store = Store::open_in_memory(options(15)).unwrap();
    let body = json!({ "layout": "v1" });
    let first = store
        .append_event_once("cgroup-layout", T0, "collector.unsupported", &body)
        .unwrap();
    assert_eq!(first, Some(1));
    let again = store
        .append_event_once("cgroup-layout", T0 + 60, "collector.unsupported", &body)
        .unwrap();
    assert_eq!(again, None);
    assert_eq!(store.events_since(0, 10).unwrap().events.len(), 1);
}

#[test]
fn events_beyond_the_count_cap_are_pruned_and_counted_as_dropped() {
    let mut store = Store::open_in_memory(options(15)).unwrap();
    let extra = 10;
    let events: Vec<_> = (0..MAX_EVENTS + extra)
        .map(|i| (T0 + i, "alert.resolved".to_string(), json!({ "i": i })))
        .collect();
    assert_eq!(
        store.commit_rules(&[], &events).unwrap(),
        Some((MAX_EVENTS + extra) as u64)
    );
    store.maintain(T0 + MAX_EVENTS + extra).unwrap();
    let page = store.events_since(0, 5).unwrap();
    assert_eq!(page.dropped, extra as u64);
    assert_eq!(page.events[0].seq, extra as u64 + 1);
    assert!(!page.cursor_reset);
    let caught_up = store.events_since(extra as u64 + 3, 5).unwrap();
    assert_eq!((caught_up.dropped, caught_up.events[0].seq), (0, 14));
    // A cursor from another store starts again from the oldest kept event.
    let foreign = store.events_since(1_000_000, 5).unwrap();
    assert!(foreign.cursor_reset);
    assert_eq!(foreign.events[0].seq, extra as u64 + 1);
}

#[test]
fn the_series_list_names_the_unit_and_scale_of_each_series() {
    let mut store = Store::open_in_memory(options(15)).unwrap();
    store
        .insert(&[tick(
            T0,
            &[
                ("host/cpu.percent", 1234),
                ("unit:ssh.service/memory.used", 5),
                ("odd", 1),
            ],
        )])
        .unwrap();
    let list = store.series().unwrap();
    let found: Vec<(&str, Option<Unit>, u32)> = list
        .iter()
        .map(|s| (s.name.as_str(), s.unit, s.scale))
        .collect();
    assert_eq!(
        found,
        [
            ("host/cpu.percent", Some(Unit::Percent), 100),
            ("odd", None, 1),
            ("unit:ssh.service/memory.used", Some(Unit::Bytes), 1),
        ]
    );
}
