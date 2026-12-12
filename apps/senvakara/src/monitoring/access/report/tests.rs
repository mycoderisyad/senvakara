//! Tests of what the Access tab shows of a report.

use senvakara_app::monitoring::{ResponseTimes, SeriesPoint, Timestamp};
use slint::Model;

use super::*;

fn utc(_: i64) -> i64 {
    0
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).unwrap()
}

fn top(key: &str, count: u64, client_errors: u64, server_errors: u64) -> TopRow {
    TopRow {
        key: key.into(),
        count,
        count_error: 0,
        client_errors,
        server_errors,
        mean_ms: None,
        max_ms: None,
    }
}

fn list(rows: Vec<TopRow>, other: u64) -> TopList {
    TopList {
        rows,
        other,
        exact: true,
    }
}

fn point(secs: i64, success: u64, server_error: u64, p95_ms: Option<f64>) -> SeriesPoint {
    SeriesPoint {
        start: at(secs),
        requests: success + server_error,
        status_classes: StatusClasses {
            success,
            server_error,
            ..StatusClasses::default()
        },
        bytes_sent: 0,
        timed_requests: 0,
        p50_ms: p95_ms.map(|value| value / 2.0),
        p95_ms,
        p99_ms: p95_ms,
        max_ms: p95_ms,
    }
}

/// 1 000 requests in an hour, 20 of them 5xx, without response times.
fn report() -> AccessReport {
    AccessReport {
        start: at(0),
        end: at(3_600),
        bucket_secs: 60,
        formats: Vec::new(),
        requests: 1_000,
        malformed_requests: 0,
        unreadable_lines: 0,
        outside_range: 0,
        status_classes: StatusClasses {
            success: 900,
            redirection: 30,
            client_error: 50,
            server_error: 20,
            ..StatusClasses::default()
        },
        server_error_percent: Some(2.0),
        requests_per_minute: 16.666,
        bytes_sent: 1_610_612_736,
        response_time: None,
        response_time_hint: None,
        series: vec![point(0, 10, 0, None), point(60, 5, 2, None)],
        top_paths: list(
            vec![top("/", 600, 0, 0), top("/api/users/:id", 300, 40, 20)],
            100,
        ),
        slowest_paths: None,
        top_clients: list(vec![top("203.0.113.7", 400, 0, 0)], 600),
        error_clients: list(vec![top("198.51.100.9", 45, 40, 5)], 25),
        status_codes: vec![(200, 900), (404, 50), (301, 30), (502, 20)],
        user_agents: AgentClasses {
            browser: 700,
            bot: 200,
            tool: 60,
            other: 30,
            missing: 10,
        },
    }
}

fn timed() -> AccessReport {
    AccessReport {
        response_time: Some(ResponseTimes {
            timed_requests: 1_000,
            p50_ms: 40.0,
            p95_ms: 340.0,
            p99_ms: 1_200.0,
            max_ms: 2_500.0,
            mean_ms: 80.0,
        }),
        series: vec![point(0, 10, 0, Some(300.0)), point(60, 0, 0, None)],
        slowest_paths: Some(list(
            vec![TopRow {
                mean_ms: Some(900.0),
                max_ms: Some(2_500.0),
                ..top("/report", 12, 0, 0)
            }],
            0,
        )),
        ..report()
    }
}

fn titles(lists: &[MonBarList]) -> Vec<String> {
    lists.iter().map(|list| list.title.to_string()).collect()
}

#[test]
fn whole_numbers_are_grouped_by_thousands() {
    assert_eq!(grouped(0), "0");
    assert_eq!(grouped(999), "999");
    assert_eq!(grouped(12_345), "12 345");
    assert_eq!(grouped(1_000_000), "1 000 000");
}

#[test]
fn the_tiles_show_the_totals_and_no_invented_response_time() {
    let tiles = totals(&report());
    assert_eq!(tiles[0].value, "1 000");
    assert_eq!(
        (tiles[1].value.as_str(), tiles[1].unit.as_str()),
        ("16.7", "/min")
    );
    assert_eq!(
        (tiles[2].value.as_str(), tiles[2].unit.as_str()),
        ("2.0", "%")
    );
    assert_eq!(tiles[3].value, "");
    assert_eq!(tiles[3].empty, "Not logged by this log format.");
    assert_eq!(
        (tiles[4].value.as_str(), tiles[4].unit.as_str()),
        ("1.5", "GiB")
    );
    assert_eq!(times_sentence(&report()), "");
}

#[test]
fn logged_response_times_fill_their_tile_and_their_sentence() {
    let tiles = totals(&timed());
    assert_eq!(
        (tiles[3].value.as_str(), tiles[3].unit.as_str()),
        ("340", "ms")
    );
    assert_eq!(tiles[3].empty, "");
    assert!(times_sentence(&timed()).starts_with(
        "Response time over 1 000 timed requests: median 40 ms, 95th percentile 340 ms"
    ));
}

#[test]
fn a_range_without_requests_says_so_instead_of_a_zero_error_rate() {
    let empty = AccessReport {
        requests: 0,
        server_error_percent: None,
        ..report()
    };
    assert_eq!(totals(&empty)[2].empty, "No request in this time range.");
}

#[test]
fn the_status_classes_always_list_the_four_usual_ones_with_their_share() {
    let lists = lists(&report());
    let classes: Vec<MonBar> = lists[0].rows.iter().collect();
    let labels: Vec<&str> = classes.iter().map(|row| row.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "2xx Success",
            "3xx Redirect",
            "4xx Client error",
            "5xx Server error"
        ]
    );
    assert_eq!(classes[0].value, "900");
    assert_eq!(classes[0].detail, "90.0 %");
    assert_eq!(classes[0].share, 0.9);
    assert_eq!(classes[3].tone, "bad");
    let codes: Vec<MonBar> = lists[1].rows.iter().collect();
    assert_eq!(codes[1].label, "404");
    assert_eq!(codes[1].tone, "warn");
}

#[test]
fn slowest_paths_are_listed_only_when_times_are_logged() {
    assert_eq!(
        titles(&lists(&report())),
        [
            "Status classes",
            "Status codes",
            "Most requested paths",
            "Top clients",
            "Clients with the most errors (4xx and 5xx)",
            "User agents",
        ]
    );
    let with_times = lists(&timed());
    assert_eq!(with_times[3].title, "Slowest paths");
    let row = with_times[3].rows.row_data(0).unwrap();
    assert_eq!(row.value, "mean 900 ms");
    assert_eq!(row.detail, "12 requests  ·  slowest 2.5 s");
}

#[test]
fn a_top_table_says_what_it_leaves_out_and_when_it_estimates() {
    let lists = lists(&report());
    let paths = &lists[2];
    assert_eq!(paths.note, "100 more requests came from paths not listed.");
    let second = paths.rows.row_data(1).unwrap();
    assert_eq!(second.label, "/api/users/:id");
    assert_eq!(second.detail, "4xx 40  ·  5xx 20");
    assert_eq!(second.share, 0.5);
    assert_eq!(second.tone, "bad");
    let estimated = TopList {
        rows: vec![TopRow {
            count_error: 3,
            ..top("/", 10, 0, 0)
        }],
        other: 0,
        exact: false,
    };
    let list = by_count("Most requested paths", "paths", &estimated);
    assert_eq!(
        list.rows.row_data(0).unwrap().value,
        "10 (at most 3 too high)"
    );
    assert!(list.note.starts_with("The counts are estimates"));
}

#[test]
fn a_path_from_a_host_is_plain_text_of_a_capped_length() {
    let hostile = format!("/a\u{1b}[31m{}\n", "x".repeat(500));
    let list = by_count(
        "Most requested paths",
        "paths",
        &list(vec![top(&hostile, 1, 0, 0)], 0),
    );
    let label = list.rows.row_data(0).unwrap().label;
    assert_eq!(label.chars().count(), KEY_CAP);
    assert!(label.starts_with("/a [31mxxx"));
}

#[test]
fn the_requests_chart_has_a_line_per_class_that_occurs() {
    let series = request_series(&report());
    let labels: Vec<&str> = series.iter().map(|series| series.label.as_str()).collect();
    assert_eq!(labels, ["2xx", "5xx"]);
    assert_eq!(series[0].points, [(0, 10.0), (60_000, 5.0)]);
    assert_eq!(series[1].points, [(0, 0.0), (60_000, 2.0)]);
    assert_eq!(series[1].colour, 3);
    assert_eq!(series[0].interval_ms, 60_000);
}

#[test]
fn the_response_time_chart_is_empty_without_times_and_has_gaps_between_them() {
    assert!(latency_series(&report()).is_empty());
    let series = latency_series(&timed());
    assert_eq!(series.len(), 3);
    assert_eq!(series[1].points[0], (0, 300.0));
    assert!(series[1].points[1].1.is_nan());
}

#[test]
fn the_summary_names_the_stretch_the_pieces_and_what_was_not_counted() {
    assert_eq!(
        summary(&report(), &utc),
        "1 000 requests from Jan 1 00:00 to 01:00, counted in pieces of 1 min."
    );
    let rough = AccessReport {
        malformed_requests: 3,
        unreadable_lines: 1,
        ..report()
    };
    assert!(summary(&rough, &utc).ends_with(
        "3 had no request line that could be read. 1 line did not read in the log's format \
         and is not counted."
    ));
}

fn log(reason: Option<&str>, rotation: Rotation, window_start: u64) -> AccessLogView {
    AccessLogView {
        host_id: "h1".into(),
        path: "/var/log/nginx/access.log".into(),
        component_ids: vec!["c1".into()],
        bytes_read: 1_048_576,
        window_start,
        rotation,
        report: reason.is_none().then(report),
        not_readable: None,
        reason: reason.map(str::to_string),
    }
}

#[test]
fn a_log_says_what_was_read_of_it_or_why_nothing_was() {
    let read = log_row(&log(None, Rotation::Gzip, 4_096), "vps");
    assert_eq!(read.status, "Read");
    assert_eq!(
        read.note,
        "1 MiB read, the newest part of the file: older entries were not read. 1 000 requests \
         in the time range. The previous rotation is a gzip file and was not read."
    );
    let denied = log_row(
        &log(
            Some("Not readable: needs group adm"),
            Rotation::NotNeeded,
            0,
        ),
        "vps",
    );
    assert_eq!(denied.status, "Not readable");
    assert_eq!(denied.tone, "attention");
    assert_eq!(denied.note, "Not readable: needs group adm.");
    assert_eq!(denied.host, "vps");
}
