use senvakara_app::monitoring::{Availability, CheckSpec, HttpMethod, HttpTarget, StatusWindow};

use super::*;

const T0: i64 = 1_800_000_000_000;

fn utc(_: i64) -> i64 {
    0
}

fn check(target: Target) -> CheckView {
    CheckView {
        spec: CheckSpec {
            id: "k1".into(),
            name: "Website".into(),
            interval_secs: 60,
            timeout_secs: 10,
            window: StatusWindow {
                checks: 5,
                failures: 3,
            },
            allow_private: false,
            paused: false,
            target,
        },
        paused: false,
        component_id: None,
    }
}

fn http() -> Target {
    Target::Http(HttpTarget {
        url: "https://app.example.com/health".into(),
        method: HttpMethod::Get,
        accepted: vec!["200-299".into()],
        body: None,
        follow_redirects: true,
        max_body_bytes: 65_536,
    })
}

fn result(at_ms: i64, outcome: CheckResultOutcome, response_ms: Option<u32>) -> CheckResult {
    CheckResult {
        at_ms,
        outcome,
        response_ms,
    }
}

fn down(reason: &str) -> CheckResultOutcome {
    CheckResultOutcome::Down {
        reason: reason.into(),
    }
}

fn status(status: Status) -> CheckStatusView {
    CheckStatusView {
        id: "k1".into(),
        name: "Website".into(),
        kind: "http".into(),
        status,
        last: None,
        open_incident: None,
        days_left: None,
        paused: false,
        component_id: None,
    }
}

fn results(results: Vec<CheckResult>, hours: Vec<HourRow>) -> ResultsView {
    ResultsView {
        check_id: "k1".into(),
        tier: ResultsTier::Auto,
        results,
        hours,
        truncated: false,
    }
}

#[test]
fn every_kind_of_target_says_what_it_looks_at() {
    assert_eq!(target_text(&http()), "https://app.example.com/health");
    let tcp = Target::Tcp {
        host: "db.example.com".into(),
        port: 5432,
    };
    assert_eq!(target_text(&tcp), "db.example.com port 5432");
    let dns = Target::Dns {
        name: "example.com".into(),
        expect: Some("192.0.2.1".parse().unwrap()),
    };
    assert_eq!(target_text(&dns), "example.com resolves to 192.0.2.1");
    let heartbeat = Target::Heartbeat {
        token: None,
        period_secs: 86_400,
        grace_secs: 600,
    };
    assert_eq!(target_text(&heartbeat), "A call every 1 d, 10 min of grace");
    assert_eq!(KINDS[kind_index(&heartbeat)], "Heartbeat");
    assert_eq!(KINDS[kind_index(&tcp)], "TCP port");
}

#[test]
fn a_target_from_the_hub_is_shown_on_one_line() {
    let ping = Target::Ping {
        host: "host\u{1b}[31m\nname".into(),
    };
    assert_eq!(target_text(&ping), "host [31m name");
}

#[test]
fn the_days_a_certificate_has_left_are_a_sentence() {
    assert_eq!(days_text(12), "The certificate expires in 12 days.");
    assert_eq!(days_text(1), "The certificate expires in 1 day.");
    assert_eq!(days_text(0), "The certificate expires today.");
    assert_eq!(days_text(-3), "The certificate expired 3 days ago.");
}

#[test]
fn the_last_result_says_when_and_how_it_went() {
    let up = result(T0, CheckResultOutcome::Up, Some(120));
    assert_eq!(last_text(&up, &utc), "Up at Jan 15 08:00:00 in 120 ms.");
    let failed = result(T0, down("connection\trefused"), None);
    assert_eq!(
        last_text(&failed, &utc),
        "Down at Jan 15 08:00:00: connection refused."
    );
    let skipped = result(
        T0,
        CheckResultOutcome::NotRun {
            reason: "the address is private".into(),
        },
        None,
    );
    assert!(last_text(&skipped, &utc).starts_with("Not run at "));
}

#[test]
fn a_check_without_a_result_says_so_and_a_paused_one_is_paused() {
    let row = check_row(&check(http()), None, None, &utc);
    assert_eq!(
        (row.tone.as_str(), row.status.as_str()),
        ("idle", "No result yet")
    );
    assert_eq!(row.last.as_str(), "");
    assert_eq!(row.kind.as_str(), "HTTP");
    assert!(!row.heartbeat);

    let paused = CheckView {
        paused: true,
        ..check(http())
    };
    let row = check_row(&paused, Some(&status(Status::Down)), None, &utc);
    assert_eq!(row.status.as_str(), "Paused");
    assert!(row.paused);
}

#[test]
fn a_check_that_is_down_shows_its_incident_and_its_endpoint() {
    let state = CheckStatusView {
        last: Some(result(T0, down("timeout"), None)),
        open_incident: Some(IncidentRow {
            id: 7,
            check_id: "k1".into(),
            started_ms: T0 - 60_000,
            ended_ms: None,
            cause: "timeout".into(),
            failed_checks: 3,
        }),
        days_left: Some(12),
        ..status(Status::Down)
    };
    let row = check_row(&check(http()), Some(&state), Some("website of Shop"), &utc);
    assert_eq!(
        (row.tone.as_str(), row.status.as_str()),
        ("attention", "Down")
    );
    assert_eq!(
        row.incident.as_str(),
        "Down since Jan 15 07:59:00: timeout."
    );
    assert_eq!(row.days.as_str(), "The certificate expires in 12 days.");
    assert_eq!(row.linked.as_str(), "Stands for website of Shop.");
}

#[test]
fn an_incident_says_how_long_it_lasted_or_that_it_is_open() {
    let mut incident = IncidentRow {
        id: 1,
        check_id: "k1".into(),
        started_ms: T0,
        ended_ms: Some(T0 + 12 * 60_000),
        cause: "HTTP 503".into(),
        failed_checks: 4,
    };
    let closed = incident_row(&incident, T0 + 3_600_000, &utc);
    assert_eq!(closed.state.as_str(), "Closed");
    assert_eq!(closed.when.as_str(), "Jan 15 08:00 to 08:12 (12 min)");
    assert_eq!(closed.cause.as_str(), "HTTP 503. 4 failed checks.");

    incident.ended_ms = None;
    let open = incident_row(&incident, T0 + 3_600_000, &utc);
    assert_eq!(
        (open.tone.as_str(), open.state.as_str()),
        ("attention", "Open")
    );
    assert_eq!(open.when.as_str(), "Since Jan 15 08:00:00 (1 h)");
}

#[test]
fn availability_is_a_percentage_only_when_a_result_was_counted() {
    let mut answer = AvailabilityAnswer {
        source: ResultsTier::Raw,
        from_ms: T0,
        to_ms: T0 + 86_400_000,
        counted: Availability {
            up_ms: 86_000_000,
            down_ms: 300_000,
            no_data_ms: 100_000,
            maintenance_ms: 0,
        },
        percent: Some(99.652),
        rows: 1440,
    };
    let text = availability_text(&answer, &utc);
    assert!(text.starts_with(
        "99.65 % up between Jan 15 08:00 to Jan 16 08:00, counted from 1440 results."
    ));
    assert!(text.contains("Down for 5 min"));
    assert!(text.contains("without a result left out"));
    assert!(!text.contains("maintenance"));

    answer.percent = None;
    let none = availability_text(&answer, &utc);
    assert!(none.starts_with("No result between "));
    assert!(!none.contains('%'));
}

#[test]
fn a_result_stands_until_the_next_one_but_not_across_a_gap() {
    let view = results(
        vec![
            result(T0, CheckResultOutcome::Up, Some(100)),
            result(T0 + 60_000, down("timeout"), None),
            // Nobody looked for an hour after this one.
            result(T0 + 120_000, CheckResultOutcome::Up, Some(90)),
            result(T0 + 3_720_000, CheckResultOutcome::Up, Some(95)),
        ],
        Vec::new(),
    );
    let pieces = intervals(&view, 60_000, T0 + 3_780_000);
    assert_eq!(pieces.len(), 4);
    assert_eq!((pieces[0].to_ms, pieces[0].state), (T0 + 60_000, State::Up));
    assert_eq!(pieces[1].state, State::Down);
    assert_eq!(
        pieces[2].to_ms,
        T0 + 120_000 + 150_000,
        "two and a half intervals"
    );
    assert_eq!(
        pieces[3].to_ms,
        T0 + 3_780_000,
        "the last one stands until the end"
    );
}

#[test]
fn an_hour_with_a_failed_check_is_down_and_an_empty_one_unknown() {
    let hour = |hour_ms: i64, up: u32, down: u32, mean: Option<f64>| HourRow {
        hour_ms,
        up,
        down,
        not_run: 0,
        response_min_ms: None,
        response_max_ms: None,
        response_mean_ms: mean,
        availability: Availability {
            up_ms: 0,
            down_ms: 0,
            no_data_ms: 0,
            maintenance_ms: 0,
        },
    };
    let view = results(
        Vec::new(),
        vec![
            hour(T0, 60, 0, Some(110.5)),
            hour(T0 + 3_600_000, 58, 2, Some(300.0)),
            hour(T0 + 7_200_000, 0, 0, None),
        ],
    );
    let states: Vec<State> = intervals(&view, 60_000, T0 + 10_800_000)
        .iter()
        .map(|piece| piece.state)
        .collect();
    assert_eq!(states, [State::Up, State::Down, State::Unknown]);

    let series = response_series(&view, 60_000);
    assert_eq!(series.len(), 1);
    assert_eq!(series[0].interval_ms, 3_600_000);
    assert_eq!(series[0].points, [(T0, 110.5), (T0 + 3_600_000, 300.0)]);
    assert!(history_note(&view).starts_with("Showing 3 hourly rows"));
}

#[test]
fn only_results_with_a_response_time_are_points_of_the_chart() {
    let view = results(
        vec![
            result(T0, CheckResultOutcome::Up, Some(100)),
            result(T0 + 60_000, down("timeout"), None),
        ],
        Vec::new(),
    );
    let series = response_series(&view, 60_000);
    assert_eq!(series[0].points, [(T0, 100.0)]);
    assert_eq!(history_note(&view), "Showing 2 results.");

    let empty = results(Vec::new(), Vec::new());
    assert!(response_series(&empty, 60_000).is_empty());
    assert_eq!(
        history_note(&empty),
        "The hub has no result of this check in this range."
    );
    let cut = ResultsView {
        truncated: true,
        ..view
    };
    assert!(history_note(&cut).contains("pick a shorter one"));
}

#[test]
fn a_maintenance_window_says_what_it_covers_and_when() {
    let weekly = MaintenanceEntry {
        check_id: None,
        window: MaintenanceWindow::Weekly {
            weekday: 0,
            start_minute: 125,
            duration_mins: 60,
        },
        label: "Weekly backup".into(),
    };
    let row = window_row(0, &weekly, None, &utc);
    assert_eq!(row.label.as_str(), "Weekly backup");
    assert_eq!(
        row.detail.as_str(),
        "Every check, weekly on Monday at 02:05 UTC for 60 min"
    );

    let once = MaintenanceEntry {
        check_id: Some("k1".into()),
        window: MaintenanceWindow::Once {
            start_ms: T0,
            end_ms: T0 + 7_200_000,
        },
        label: String::new(),
    };
    let row = window_row(1, &once, Some("Website"), &utc);
    assert_eq!(row.index, 1);
    assert_eq!(row.label.as_str(), "Maintenance");
    assert_eq!(row.detail.as_str(), "Website, once, Jan 15 08:00 to 10:00");
    assert!(window_row(1, &once, None, &utc)
        .detail
        .starts_with("A check that was removed"));
}

#[test]
fn endpoints_without_a_check_are_counted_on_the_apps_tab() {
    assert_eq!(unwatched_note(2, 2), "");
    assert!(unwatched_note(2, 1).starts_with("1 endpoint of this app has no check yet."));
    assert!(unwatched_note(3, 0).starts_with("3 endpoints of this app have no check yet."));
}
