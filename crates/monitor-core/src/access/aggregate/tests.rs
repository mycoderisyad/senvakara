use std::time::{Duration, Instant};

use super::*;
use crate::access::topk::TOP_CAPACITY;
use crate::access::{
    requests_per_minute, server_error_percent, slowest_response_ms, AccessReader, AccessSignals,
};

const COMBINED: &[u8] = include_bytes!("../../../tests/fixtures/access/nginx-combined.txt");
const TIMED: &[u8] = include_bytes!("../../../tests/fixtures/access/nginx-timed.txt");
const CADDY: &[u8] = include_bytes!("../../../tests/fixtures/access/caddy.jsonl");

/// 2026-12-11T10:00:00Z in seconds.
const TEN_OCLOCK: i64 = 1_796_983_200;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_nanos((TEN_OCLOCK + secs) * 1_000_000_000)
}

fn range(from: i64, to: i64) -> TimeRange {
    TimeRange::new(at(from), at(to)).expect("a valid range")
}

fn minutes(from: i64, to: i64) -> AccessAggregate {
    AccessAggregate::new(range(from * 60, to * 60), 60).expect("whole minutes")
}

/// Reads `bytes` in chunks of `chunk` bytes with the format detected.
fn feed(aggregate: &mut AccessAggregate, bytes: &[u8], chunk: usize) -> AccessFormat {
    let mut reader = AccessReader::new(AccessFormat::Unknown);
    for piece in bytes.chunks(chunk) {
        reader.push(piece, aggregate);
    }
    reader.finish(aggregate)
}

fn keys(list: &TopList) -> Vec<(&str, u64)> {
    list.rows
        .iter()
        .map(|row| (row.key.as_str(), row.count))
        .collect()
}

#[test]
fn counts_of_the_fixture_equal_the_count_made_by_hand() {
    let mut aggregate = minutes(0, 5);
    // Odd chunks split lines and escapes, as reads over SSH do.
    assert_eq!(
        feed(&mut aggregate, COMBINED, 7),
        AccessFormat::NginxCombined
    );
    let report = aggregate.report(10);
    // By hand, from nginx-combined.txt over [10:00, 10:05): 16 lines that
    // are not blank; 2 do not read ("this is not...", "GET / HTTP/1.1");
    // 09:59:59 and 10:05:00 fall outside; 12 requests remain, of which the
    // TLS hello and "-" are malformed.
    assert_eq!(report.requests, 12);
    assert_eq!(report.unreadable_lines, 2);
    assert_eq!(report.outside_range, 2);
    assert_eq!(report.malformed_requests, 2);
    // 101; 200, 200, 201, 200; 304; 400, 400, 499, 404; 500, 502.
    let classes = report.status_classes;
    assert_eq!(
        (classes.informational, classes.success, classes.redirection),
        (1, 4, 1)
    );
    assert_eq!(
        (classes.client_error, classes.server_error, classes.other),
        (4, 2, 0)
    );
    let percent = report.server_error_percent.expect("requests came");
    assert!((percent - 200.0 / 12.0).abs() < 1e-9, "{percent}");
    assert!((report.requests_per_minute - 2.4).abs() < 1e-9);
    // 512 + 1024 + 64 + 150 + 32 + 157 + 153, the rest sent 0.
    assert_eq!(report.bytes_sent, 2092);
    let per_minute: Vec<u64> = report.series.iter().map(|point| point.requests).collect();
    assert_eq!(per_minute, [3, 3, 3, 1, 2]);
    assert_eq!(report.series[1].start, at(60));
    assert_eq!(report.series[2].status_classes.server_error, 2);
    assert_eq!(
        keys(&report.top_paths),
        [
            ("/users/:id", 3),
            ("/api/orders", 2),
            ("/", 1),
            ("/api/orders/:id", 1),
            ("/search", 1),
            ("/users/:id/avatar.png", 1),
            ("/ws", 1),
        ]
    );
    assert_eq!((report.top_paths.other, report.top_paths.exact), (0, true));
    assert_eq!(
        keys(&report.top_clients),
        [
            ("192.0.2.10", 4),
            ("198.51.100.4", 2),
            ("2001:db8::7", 2),
            ("203.0.113.9", 2),
            ("192.0.2.11", 1),
            ("192.0.2.12", 1),
        ]
    );
    assert_eq!(
        keys(&report.error_clients),
        [
            ("198.51.100.4", 2),
            ("203.0.113.9", 2),
            ("192.0.2.11", 1),
            ("2001:db8::7", 1),
        ]
    );
    let orders = &report.top_paths.rows[1];
    assert_eq!((orders.client_errors, orders.server_errors), (0, 1));
    assert_eq!(report.status_codes[..2], [(200, 3), (400, 2)]);
    assert_eq!(report.status_codes.len(), 9);
    let agents = report.user_agents;
    assert_eq!(
        (
            agents.browser,
            agents.bot,
            agents.tool,
            agents.other,
            agents.missing
        ),
        (5, 1, 3, 0, 3)
    );
}

#[test]
fn a_log_without_response_times_offers_the_format_and_invents_nothing() {
    let mut aggregate = minutes(0, 5);
    feed(&mut aggregate, COMBINED, 4096);
    let report = aggregate.report(10);
    assert_eq!(report.response_time, None);
    assert_eq!(report.slowest_paths, None);
    assert!(report.series.iter().all(|point| point.timed_requests == 0
        && point.p50_ms.is_none()
        && point.p95_ms.is_none()
        && point.p99_ms.is_none()
        && point.max_ms.is_none()));
    assert!(report
        .top_paths
        .rows
        .iter()
        .all(|row| row.mean_ms.is_none() && row.max_ms.is_none()));
    match report.response_time_hint {
        Some(ResponseTimeHint::NginxLogFormat {
            log_format,
            access_log,
        }) => {
            assert_eq!(log_format, crate::access::NGINX_TIMED_LOG_FORMAT);
            assert!(access_log.ends_with(" senvakara;"));
        }
        other => panic!("expected the nginx offer, got {other:?}"),
    }
    assert_eq!(slowest_response_ms(&aggregate, range(0, 300)), None);
}

#[test]
fn an_empty_range_gives_no_hint_and_no_error_rate() {
    let report = minutes(0, 5).report(10);
    assert_eq!(report.requests, 0);
    assert_eq!(report.server_error_percent, None);
    assert_eq!(report.response_time_hint, None);
    assert_eq!(report.series.len(), 5);
}

#[test]
fn timed_logs_give_quantiles_and_slowest_paths() {
    let mut aggregate = minutes(0, 2);
    assert_eq!(feed(&mut aggregate, TIMED, 13), AccessFormat::NginxTimed);
    let report = aggregate.report(10);
    assert_eq!(report.response_time_hint, None);
    // Times, sorted: 0, 4, 80, 120, 60001 ms.
    let times = report.response_time.expect("times were logged");
    assert_eq!(times.timed_requests, 5);
    assert!(
        (times.p50_ms - 80.0).abs() <= 80.0 * 0.016,
        "{}",
        times.p50_ms
    );
    assert!(times.p95_ms <= 60_001.0 && times.p95_ms >= 60_001.0 * 0.984);
    assert_eq!(times.max_ms, 60_001.0);
    assert!((times.mean_ms - 60_205.0 / 5.0).abs() < 1e-6);
    let slowest = report.slowest_paths.expect("times were logged");
    assert_eq!(slowest.rows[0].key, "/api/checkout");
    assert_eq!(slowest.rows[0].max_ms, Some(60_001.0));
    assert_eq!(slowest.rows[1].key, "/api/cart");
    assert_eq!(slowest.rows[1].mean_ms, Some(100.0));
    assert_eq!(report.series[1].max_ms, Some(60_001.0));
    assert_eq!(slowest_response_ms(&aggregate, range(0, 60)), Some(120.0));
}

#[test]
fn caddy_logs_count_and_have_times() {
    let mut aggregate = minutes(0, 2);
    assert_eq!(feed(&mut aggregate, CADDY, 100), AccessFormat::CaddyJson);
    let report = aggregate.report(10);
    // Four access entries; the reverse_proxy line is no request.
    assert_eq!((report.requests, report.unreadable_lines), (4, 0));
    assert_eq!(report.malformed_requests, 1);
    assert_eq!(report.formats, [AccessFormat::CaddyJson]);
    assert_eq!(report.response_time.map(|t| t.max_ms), Some(1500.0));
}

#[test]
fn signals_read_whole_buckets_of_a_window() {
    let mut aggregate = minutes(0, 5);
    feed(&mut aggregate, COMBINED, 4096);
    // [10:00:30, 10:02:30) holds the buckets of 10:01 and 10:02: six
    // requests, two of them 5xx.
    let window = range(30, 150);
    let signals = AccessSignals::read(&aggregate, window).expect("buckets in the window");
    assert_eq!((signals.start, signals.end), (at(60), at(180)));
    assert_eq!(signals.requests, 6);
    assert_eq!(requests_per_minute(&aggregate, window), Some(3.0));
    let percent = server_error_percent(&aggregate, window).expect("requests came");
    assert!((percent - 100.0 / 3.0).abs() < 1e-9);
    assert_eq!(server_error_percent(&aggregate, range(180, 240)), Some(0.0));
    assert_eq!(AccessSignals::read(&aggregate, range(400, 500)), None);
}

#[test]
fn adjacent_and_equal_ranges_merge_into_the_same_counts() {
    let mut whole = minutes(0, 5);
    feed(&mut whole, COMBINED, 4096);
    let mut early = minutes(0, 2);
    feed(&mut early, COMBINED, 4096);
    let mut late = minutes(2, 5);
    feed(&mut late, COMBINED, 4096);
    late.merge(&early).expect("adjacent ranges");
    let (merged, expected) = (late.report(10), whole.report(10));
    assert_eq!((merged.start, merged.end), (at(0), at(300)));
    assert_eq!(merged.series, expected.series);
    assert_eq!(merged.top_paths, expected.top_paths);
    assert_eq!(merged.top_clients, expected.top_clients);
    assert_eq!(merged.status_codes, expected.status_codes);

    // Two files of one site over the same range.
    let middle = COMBINED.len() / 2;
    let cut = COMBINED[..middle]
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |at| at + 1);
    let mut one = minutes(0, 5);
    feed(&mut one, &COMBINED[..cut], 64);
    let mut two = minutes(0, 5);
    feed(&mut two, &COMBINED[cut..], 64);
    one.merge(&two).expect("equal ranges");
    let report = one.report(10);
    assert_eq!(report.requests, expected.requests);
    assert_eq!(report.series, expected.series);
    assert_eq!(report.top_paths, expected.top_paths);
}

#[test]
fn ranges_that_do_not_fit_are_refused() {
    assert_eq!(
        AccessAggregate::new(range(0, 90), 60).err(),
        Some(AggregateError::BucketMismatch(60))
    );
    assert_eq!(
        AccessAggregate::new(range(0, 60), 0).err(),
        Some(AggregateError::BucketMismatch(0))
    );
    assert!(matches!(
        AccessAggregate::new(range(0, 2 * 86_400), 60),
        Err(AggregateError::TooManyBuckets(2880))
    ));
    let mut first = minutes(0, 2);
    assert_eq!(
        first.merge(&minutes(3, 4)).err(),
        Some(AggregateError::NotAdjacent)
    );
    let other_width = AccessAggregate::new(range(120, 240), 120).expect("two buckets");
    assert!(first.merge(&other_width).is_err());
    let day = AccessAggregate::new(range(120, 120 + 86_400), 60).expect("a day");
    assert!(matches!(
        first.merge(&day),
        Err(AggregateError::TooManyBuckets(_))
    ));
    assert_eq!(first.range(), range(0, 120));
}

#[test]
fn a_read_that_starts_mid_line_drops_the_fragment() {
    let mut aggregate = minutes(0, 5);
    let mut reader = AccessReader::new(AccessFormat::NginxCombined).starting_mid_line();
    reader.push(
        b"13:55:36 +0000] \"GET / HTTP/1.1\" 200 1 \"-\" \"-\"\n",
        &mut aggregate,
    );
    reader.push(
        b"192.0.2.1 - - [11/Dec/2026:10:00:00 +0000] \"GET / HTTP/1.1\" 200 1 \"-\" \"-\"",
        &mut aggregate,
    );
    assert_eq!(aggregate.report(1).requests, 0, "the last line waits");
    reader.finish(&mut aggregate);
    let report = aggregate.report(1);
    assert_eq!((report.requests, report.unreadable_lines), (1, 0));
}

#[test]
fn space_saving_is_exact_below_the_cap_and_bounded_above_it() {
    let mut table = TopCounter::default();
    let stats = KeyStats::of(200, None);
    for key in 0..TOP_CAPACITY {
        table.add(&key.to_string(), &stats);
    }
    assert!(table.exact());
    // Heavy keys arrive late, among a flood of keys seen once.
    let mut seen = TOP_CAPACITY as u64;
    for round in 0..20_000u64 {
        table.add(&format!("once-{round}"), &stats);
        seen += 1;
        if round % 4 == 0 {
            table.add("heavy-a", &stats);
            seen += 1;
        }
        if round % 10 == 0 {
            table.add("heavy-b", &stats);
            seen += 1;
        }
    }
    assert!(!table.exact());
    let bound = seen / TOP_CAPACITY as u64;
    for (key, true_count) in [("heavy-a", 5_000), ("heavy-b", 2_000)] {
        let slot = table
            .slots()
            .iter()
            .find(|slot| &*slot.key == key)
            .expect("a heavy key stays in the table");
        assert!(slot.count >= true_count && slot.count - slot.error <= true_count);
        assert!(slot.error <= bound, "{} > {bound}", slot.error);
    }
    let mut other = TopCounter::default();
    for _ in 0..3_000 {
        other.add("heavy-b", &stats);
    }
    table.merge(&other);
    let merged = table
        .slots()
        .iter()
        .find(|slot| &*slot.key == "heavy-b")
        .expect("still there");
    assert!(merged.count >= 5_000 && merged.count - merged.error <= 5_000);
    assert!(table.slots().len() <= TOP_CAPACITY);
}

#[test]
fn quantiles_stay_within_the_stated_relative_error() {
    let mut fine = Latency::new(FINE);
    let mut coarse = Latency::new(COARSE);
    for micros in 1..=200_000u64 {
        fine.add(micros * 7);
        coarse.add(micros * 7);
    }
    for q in [0.5, 0.9, 0.95, 0.99, 0.999] {
        let truth = (q * 200_000.0_f64).ceil() * 7.0 / 1000.0;
        let fine_ms = fine.quantile_ms(q).expect("values");
        let coarse_ms = coarse.quantile_ms(q).expect("values");
        assert!(
            (fine_ms - truth).abs() <= truth / 64.0,
            "{q}: {fine_ms} vs {truth}"
        );
        assert!(
            (coarse_ms - truth).abs() <= truth / 16.0,
            "{q}: {coarse_ms} vs {truth}"
        );
    }
    assert_eq!(fine.max_ms(), Some(1400.0));
    assert_eq!(Latency::new(FINE).quantile_ms(0.5), None);
}

#[test]
fn a_large_log_keeps_memory_bounded_and_time_reasonable() {
    // Lines in 64 KiB reads: 1500 paths that are not ids, ids that fold,
    // 50,000 clients and a timed field. Bounded means every structure that
    // could grow with the log stops at its cap. A million lines took about
    // a minute in a debug build, so a debug run reads 200,000 and
    // `cargo test --release` the full million.
    const LINES: u64 = if cfg!(debug_assertions) {
        200_000
    } else {
        1_000_000
    };
    let mut aggregate = AccessAggregate::new(range(0, 3600), 60).expect("an hour");
    let mut reader = AccessReader::new(AccessFormat::Unknown);
    let started = Instant::now();
    let mut chunk = Vec::with_capacity(70 * 1024);
    for n in 0..LINES {
        let second = n * 3600 / LINES;
        let path = if n % 2 == 0 {
            format!("/page-{}", n % 1500)
        } else {
            format!("/item/{n}")
        };
        let status = if n % 50 == 0 { 503 } else { 200 };
        chunk.extend_from_slice(
            format!(
                "10.{}.{}.{} - - [11/Dec/2026:10:{:02}:{:02} +0000] \"GET {path}?q={n} HTTP/1.1\" \
                 {status} 100 \"-\" \"curl/8.5.0\" rt={}.{:03}\n",
                n % 50_000 / 65_536,
                n % 50_000 / 256 % 256,
                n % 256,
                second / 60,
                second % 60,
                n % 3,
                n % 1000,
            )
            .as_bytes(),
        );
        if chunk.len() >= 64 * 1024 {
            reader.push(&chunk, &mut aggregate);
            chunk.clear();
        }
    }
    reader.push(&chunk, &mut aggregate);
    assert_eq!(reader.finish(&mut aggregate), AccessFormat::NginxTimed);
    let elapsed = started.elapsed();

    assert!(aggregate.paths.slots().len() <= TOP_CAPACITY);
    assert!(aggregate.clients.slots().len() <= TOP_CAPACITY);
    assert!(aggregate.error_clients.slots().len() <= TOP_CAPACITY);
    assert_eq!(aggregate.buckets.len(), 60);
    assert!(aggregate.status_codes.len() <= 1000);
    let report = aggregate.report(20);
    assert_eq!(report.requests, LINES);
    assert_eq!(report.status_classes.server_error, LINES / 50);
    assert_eq!(report.top_paths.rows[0].key, "/item/:id");
    assert_eq!(report.top_paths.rows[0].count, LINES / 2);
    assert_eq!(
        report.top_paths.rows.iter().map(|r| r.count).sum::<u64>() + report.top_paths.other,
        LINES
    );
    assert!(!report.top_clients.exact);
    assert!(report.response_time.is_some());
    // Generous, for a debug build on a busy machine.
    assert!(elapsed < Duration::from_secs(120), "{elapsed:?}");
}
