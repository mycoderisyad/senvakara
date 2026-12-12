//! Status, incidents, maintenance, availability, roll-up and pruning
//! (MON-IMPL-43), through the `hub.*` answers where the desktop sees them.

use senvakara_monitor_core::protocol::{
    AvailabilityAnswer, AvailabilityQuery, ChecksList, ChecksPut, End, EndStatus, ErrorCode,
    HubRequest, IncidentsPage, IncidentsQuery, Kind, MaintenanceEntry, MaintenanceList,
    MaintenancePut, ResultsChunk, ResultsRead, ResultsTier, SignalList, StatusList,
};
use senvakara_monitor_core::rules::Value;
use senvakara_monitor_core::uptime::{CheckResult, MaintenanceWindow, Status};
use serde_json::json;

use super::{INCIDENT_CLOSED, INCIDENT_OPENED};
use crate::hub::answer::tests::{ask, refused, reply};
use crate::hub::checks::Measured;
use crate::hub::store::{HubStore, DAY_MS, HOUR_MS};
use crate::hub::testing::{auth, hub, TestHub, T0_MS};
use crate::hub::MsClock;

const MINUTE: i64 = 60_000;

fn with_checks(checks: serde_json::Value) -> TestHub {
    let test = hub();
    let request = HubRequest::ChecksPut(ChecksPut {
        auth: auth(),
        version: 1,
        checks: serde_json::from_value(checks).unwrap(),
    });
    let _: ChecksList = reply(&test.hub, request);
    test
}

fn site() -> TestHub {
    with_checks(json!([
        {"id": "site", "name": "Shop", "target": {"type": "http", "url": "https://example.org/"}}
    ]))
}

fn record(test: &TestHub, result: CheckResult) {
    let measured = Measured {
        result,
        days_left: None,
    };
    test.hub.record("site", measured);
}

fn up(minute: i64) -> CheckResult {
    CheckResult::up(T0_MS + minute * MINUTE, 120)
}

fn down(minute: i64) -> CheckResult {
    CheckResult::down(T0_MS + minute * MINUTE, "status 503")
}

fn incidents(test: &TestHub) -> IncidentsPage {
    let query = IncidentsQuery {
        check_id: None,
        before_id: None,
        limit: 50,
    };
    reply(&test.hub, HubRequest::Incidents(query))
}

#[test]
fn three_failures_in_five_open_an_incident_and_recovery_closes_it_with_events() {
    let test = site();
    for minute in 0..3 {
        record(&test, down(minute));
    }
    assert_eq!(test.events.kinds(), [INCIDENT_OPENED]);
    let status: StatusList = reply(&test.hub, HubRequest::Status);
    let shop = &status.checks[0];
    assert_eq!((shop.status, shop.name.as_str()), (Status::Down, "Shop"));
    assert_eq!(shop.open_incident.as_ref().unwrap().cause, "status 503");
    assert_eq!(shop.last, Some(down(2)));
    for minute in 3..6 {
        record(&test, up(minute));
    }
    assert_eq!(test.events.kinds(), [INCIDENT_OPENED, INCIDENT_CLOSED]);
    let page = incidents(&test);
    assert_eq!(page.incidents.len(), 1);
    let closed = &page.incidents[0];
    assert_eq!(closed.started_ms, T0_MS);
    assert_eq!(closed.ended_ms, Some(T0_MS + 5 * MINUTE));
    assert_eq!(closed.failed_checks, 3);
    let events = test.events.0.lock().unwrap();
    assert_eq!(events[1].2["incident"]["id"], closed.id);
    assert_eq!(events[1].2["check_id"], "site");
}

#[test]
fn failures_inside_a_maintenance_window_open_no_incident() {
    let test = site();
    let window = MaintenanceEntry {
        check_id: Some("site".into()),
        window: MaintenanceWindow::Once {
            start_ms: T0_MS,
            end_ms: T0_MS + 10 * MINUTE,
        },
        label: "upgrade".into(),
    };
    let put = HubRequest::MaintenancePut(MaintenancePut {
        auth: auth(),
        windows: vec![window.clone()],
    });
    let _: MaintenanceList = reply(&test.hub, put);
    let listed: MaintenanceList = reply(&test.hub, HubRequest::MaintenanceGet);
    assert_eq!(listed.windows, [window]);
    for minute in 0..5 {
        record(&test, down(minute));
    }
    assert!(test.events.kinds().is_empty());
    assert!(incidents(&test).incidents.is_empty());
}

#[test]
fn a_maintenance_window_for_an_unknown_check_or_without_the_secret_is_refused() {
    let test = site();
    let entry = MaintenanceEntry {
        check_id: Some("nothing".into()),
        window: MaintenanceWindow::Once {
            start_ms: 1,
            end_ms: 2,
        },
        label: String::new(),
    };
    let put = |auth, windows| HubRequest::MaintenancePut(MaintenancePut { auth, windows });
    assert_eq!(
        refused(&test.hub, put(auth(), vec![entry.clone()])),
        ErrorCode::BadParams
    );
    let mut stranger = auth();
    stranger.secret = "aa".repeat(32);
    assert_eq!(
        refused(&test.hub, put(stranger, Vec::new())),
        ErrorCode::Unauthorized
    );
}

#[test]
fn availability_is_counted_from_the_stored_results() {
    let test = site();
    for minute in 0..60 {
        record(
            &test,
            if minute < 45 {
                up(minute)
            } else {
                down(minute)
            },
        );
    }
    let query = AvailabilityQuery {
        check_id: "site".into(),
        from_ms: T0_MS,
        to_ms: T0_MS + 60 * MINUTE,
    };
    let answer: AvailabilityAnswer = reply(&test.hub, HubRequest::Availability(query));
    assert_eq!(answer.source, ResultsTier::Raw);
    assert_eq!(answer.rows, 60);
    assert_eq!(answer.counted.up_ms, 45 * MINUTE);
    assert_eq!(answer.counted.down_ms, 15 * MINUTE);
    assert_eq!(answer.percent, Some(75.0));
}

#[test]
fn results_stream_in_chunks_and_end_complete() {
    let test = site();
    for minute in 0..1_500 {
        record(&test, up(minute));
    }
    let read = ResultsRead {
        check_id: "site".into(),
        from_ms: T0_MS,
        to_ms: T0_MS + 2_000 * MINUTE,
        tier: ResultsTier::Raw,
    };
    let frames = ask(&test.hub, HubRequest::ResultsRead(read));
    assert_eq!(frames.len(), 3, "two CHUNKs and the END");
    let mut count = 0;
    for frame in &frames[..2] {
        assert_eq!(frame.kind, Kind::Chunk);
        let chunk: ResultsChunk =
            senvakara_monitor_core::protocol::from_payload(&frame.payload).unwrap();
        count += chunk.results.len();
    }
    assert_eq!(count, 1_500);
    let end = End::decode(&frames[2].payload).unwrap();
    assert_eq!(end.status, EndStatus::Complete);
}

#[test]
fn complete_hours_are_rolled_up_and_old_results_pruned() {
    let test = site();
    for minute in -180..-60 {
        record(
            &test,
            if minute < -120 {
                up(minute)
            } else {
                down(minute)
            },
        );
    }
    record(&test, CheckResult::up(T0_MS - 40 * DAY_MS, 90));
    test.hub.on_tick(test.clock.now_ms());
    let read = ResultsRead {
        check_id: "site".into(),
        from_ms: T0_MS - 3 * HOUR_MS,
        to_ms: T0_MS,
        tier: ResultsTier::Hour,
    };
    let frames = ask(&test.hub, HubRequest::ResultsRead(read));
    let chunk: ResultsChunk =
        senvakara_monitor_core::protocol::from_payload(&frames[0].payload).unwrap();
    let hours: Vec<_> = chunk.hours.iter().map(|h| (h.up, h.down)).collect();
    // The third hour has no result of its own; the last one reaches a
    // minute into it.
    assert_eq!(hours, [(60, 0), (0, 60), (0, 0)]);
    assert_eq!(chunk.hours[2].availability.down_ms, MINUTE);
    assert_eq!(chunk.hours[0].response_mean_ms, Some(120.0));
    let old = ResultsRead {
        check_id: "site".into(),
        from_ms: T0_MS - 41 * DAY_MS,
        to_ms: T0_MS - 39 * DAY_MS,
        tier: ResultsTier::Raw,
    };
    let frames = ask(&test.hub, HubRequest::ResultsRead(old));
    assert_eq!(frames.len(), 1, "the 40-day-old result is gone");
    let query = AvailabilityQuery {
        check_id: "site".into(),
        from_ms: T0_MS - 60 * DAY_MS,
        to_ms: T0_MS,
    };
    let answer: AvailabilityAnswer = reply(&test.hub, HubRequest::Availability(query));
    assert_eq!(answer.source, ResultsTier::Hour);
    assert_eq!(answer.counted.up_ms, HOUR_MS);
    assert_eq!(answer.counted.down_ms, HOUR_MS + MINUTE);
}

#[test]
fn the_size_cap_drops_the_oldest_results_first() {
    let mut store = HubStore::open_in_memory(1024 * 1024 + 256 * 1024).unwrap();
    let check = serde_json::from_value(json!(
        {"id": "site", "target": {"type": "tcp", "host": "example.org", "port": 22}}
    ))
    .unwrap();
    store.put_checks(1, &[check], T0_MS).unwrap().unwrap();
    let state = store.stored_check("site").unwrap().unwrap();
    for day in 0..20 {
        for n in 0..300 {
            let at = T0_MS - (20 - day) * DAY_MS + n * MINUTE;
            let reason = "x".repeat(40);
            store
                .save_result("site", &CheckResult::down(at, reason), &state)
                .unwrap();
        }
    }
    assert!(store.used_bytes().unwrap() > store.budget_bytes());
    let pruned = store.prune(T0_MS).unwrap();
    assert!(pruned.results > 0);
    assert!(store.used_bytes().unwrap() <= store.budget_bytes());
    let newest = store.results("site", T0_MS - DAY_MS, T0_MS, 10).unwrap();
    assert_eq!(newest.len(), 10, "the newest day is kept");
    assert!(store
        .results("site", 0, T0_MS - 19 * DAY_MS, 1)
        .unwrap()
        .is_empty());
}

#[test]
fn signals_carry_the_status_and_the_days_left() {
    let test = with_checks(json!([
        {"id": "site", "target": {"type": "http", "url": "https://example.org/"}},
        {"id": "cert", "target": {"type": "certificate", "host": "example.org"}}
    ]));
    record(&test, up(0));
    let measured = Measured {
        result: CheckResult::up(T0_MS, 30),
        days_left: Some(9),
    };
    test.hub.record("cert", measured);
    let list: SignalList = reply(&test.hub, HubRequest::Signals);
    let found: Vec<_> = list
        .signals
        .iter()
        .map(|s| (s.subject.as_str(), s.signal.as_str(), s.value.clone()))
        .collect();
    assert!(found.contains(&("site", "uptime.status", Value::Text("up".into()))));
    assert!(found.contains(&("cert", "tls.days_left", Value::Number(9.0))));
}

#[test]
fn a_paused_check_keeps_its_state_but_is_neither_judged_nor_signalled() {
    let paused = |paused: bool| {
        json!([
            {"id": "site", "paused": paused,
             "target": {"type": "http", "url": "https://example.org/"}},
            {"id": "beat", "paused": paused,
             "target": {"type": "heartbeat", "token": "nightly-backup-0123456789abcdef0123",
                        "period_secs": 3600, "grace_secs": 600}}
        ])
    };
    let test = with_checks(paused(true));
    record(&test, up(0));
    let list: ChecksList = reply(&test.hub, HubRequest::ChecksGet);
    assert!(list.checks.iter().all(|c| c.paused), "{list:?}");
    let (column, spec): (bool, String) = test
        .hub
        .store
        .lock()
        .unwrap()
        .conn
        .query_row(
            "SELECT paused, spec FROM checks WHERE id = 'site'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(
        column && !spec.contains("paused"),
        "the column holds the flag"
    );
    let status: StatusList = reply(&test.hub, HubRequest::Status);
    assert!(status.checks.iter().all(|c| c.paused));
    let signals: SignalList = reply(&test.hub, HubRequest::Signals);
    assert!(signals.signals.is_empty(), "{signals:?}");

    // Two days of silence: a paused heartbeat is not judged.
    test.clock.advance(2 * DAY_MS);
    test.hub.judge_heartbeats(test.clock.now_ms());
    assert!(test.events.kinds().is_empty());

    // Resumed, it has a whole period from now; the history stayed.
    let resume = HubRequest::ChecksPut(ChecksPut {
        auth: auth(),
        version: 2,
        checks: serde_json::from_value(paused(false)).unwrap(),
    });
    let list: ChecksList = reply(&test.hub, resume);
    assert!(list.checks.iter().all(|c| !c.paused));
    test.clock.advance(MINUTE);
    test.hub.judge_heartbeats(test.clock.now_ms());
    assert!(test.events.kinds().is_empty(), "{:?}", test.events.kinds());
    let signals: SignalList = reply(&test.hub, HubRequest::Signals);
    let site = signals.signals.iter().find(|s| s.subject == "site");
    assert_eq!(site.map(|s| &s.value), Some(&Value::Text("up".into())));
}
