//! What the desktop takes from an agent's events: only its own host's
//! rules and subjects, times kept near now, a cursor that never goes back
//! or past what the database keeps, and no flood of notifications.

use std::sync::{Arc, Mutex};

use senvakara_monitor_core::rules::{RuleId, Severity, SubjectId, Transition, TransitionKind};

use super::app::{event, rule_on, transition, world};
use crate::monitoring::agent::sync::sync_host;
use crate::monitoring::alerts::tests::{host, unit};
use crate::monitoring::alerts::{fold_agent, parse_rule, Notification};
use crate::monitoring::connections::now_ms;
use crate::App;

const T0: i64 = 1_800_000_000_000;
const DAY: i64 = 86_400_000;

fn heard(app: &App) -> Arc<Mutex<Vec<Notification>>> {
    let heard: Arc<Mutex<Vec<Notification>>> = Arc::default();
    let into = heard.clone();
    app.monitoring_set_notifier(Arc::new(move |n| {
        into.lock().unwrap().push(n);
        true
    }));
    heard
}

fn on(rule: &str, subject: &str, kind: TransitionKind, at_ms: i64) -> serde_json::Value {
    serde_json::to_value(Transition {
        rule: RuleId::new(rule),
        subject: SubjectId::new(subject),
        kind,
        at_ms,
        severity: Severity::Critical,
        value: None,
        notify: true,
    })
    .unwrap()
}

fn inbox_rules(app: &App) -> Vec<String> {
    let db = app.state.db.lock().unwrap();
    let inbox = db.list_inbox(None).unwrap();
    inbox.into_iter().map(|e| e.rule_id).collect()
}

fn cursor(app: &App, host: &str) -> u64 {
    let db = app.state.db.lock().unwrap();
    db.agent_record(host)
        .unwrap()
        .map_or(0, |r| r.events_cursor)
}

#[tokio::test]
async fn an_agent_speaks_only_for_the_rules_and_subjects_of_its_own_host() {
    let w = world();
    let other = host(&w.app);
    let blog = w.app.monitoring_add_app("Blog".into()).unwrap().id;
    w.app
        .monitoring_confirm(blog, other.clone(), vec![unit("api")])
        .unwrap();
    let theirs = {
        let db = w.app.state.db.lock().unwrap();
        db.list_rules(None)
            .unwrap()
            .into_iter()
            .find(|r| {
                r.host_id.as_deref() == Some(other.as_str())
                    && parse_rule(r).is_ok_and(|r| r.signal.as_str() == "pressure.memory")
            })
            .unwrap()
            .id
    };
    let memory = rule_on(&w.app, "pressure.memory");
    let restarts = rule_on(&w.app, "service.restarts_15m");
    let fired = TransitionKind::StartedFiring;
    *w.fake.events.lock().unwrap() = vec![
        event(1, "alert.started_firing", on(&theirs, "host", fired, T0)),
        event(
            2,
            "alert.started_firing",
            on(&restarts, "unit:evil.service", fired, T0),
        ),
        event(3, "alert.started_firing", on(&memory, "host", fired, T0)),
    ];
    sync_host(&w.app, &w.host, true).await.unwrap();
    assert_eq!(inbox_rules(&w.app), vec![memory]);
    assert_eq!(cursor(&w.app, &w.host), 3);
}

#[tokio::test]
async fn an_agent_time_is_kept_between_a_month_ago_and_now() {
    let w = world();
    let memory = rule_on(&w.app, "pressure.memory");
    *w.fake.events.lock().unwrap() = vec![
        event(
            1,
            "alert.started_firing",
            transition(&memory, TransitionKind::StartedFiring, i64::MAX),
        ),
        event(
            2,
            "alert.resolved",
            transition(&memory, TransitionKind::Resolved, i64::MIN),
        ),
    ];
    let before = now_ms();
    sync_host(&w.app, &w.host, true).await.unwrap();
    let after = now_ms();
    let inbox = w.app.state.db.lock().unwrap().list_inbox(None).unwrap();
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    for at in [inbox[0].first_ms, inbox[0].last_ms] {
        assert!((before - 31 * DAY..=after).contains(&at), "{at}");
    }
}

#[tokio::test]
async fn a_cursor_past_what_the_database_keeps_is_refused_before_anything_is_folded() {
    let w = world();
    let memory = rule_on(&w.app, "pressure.memory");
    *w.fake.events.lock().unwrap() = vec![event(
        u64::MAX,
        "alert.started_firing",
        transition(&memory, TransitionKind::StartedFiring, T0),
    )];
    let status = sync_host(&w.app, &w.host, true).await.unwrap();
    assert!(inbox_rules(&w.app).is_empty());
    assert_eq!(cursor(&w.app, &w.host), 0);
    let note = status.rules_note.unwrap_or_default();
    assert!(note.contains("cursor"), "{note}");
}

#[tokio::test]
async fn a_cursor_that_goes_back_is_refused_before_anything_is_folded() {
    let w = world();
    let memory = rule_on(&w.app, "pressure.memory");
    w.app
        .state
        .db
        .lock()
        .unwrap()
        .save_agent_cursor(&w.host, 10)
        .unwrap();
    *w.fake.events.lock().unwrap() = vec![event(
        11,
        "alert.started_firing",
        transition(&memory, TransitionKind::StartedFiring, T0),
    )];
    *w.fake.lying_cursor.lock().unwrap() = Some(3);
    sync_host(&w.app, &w.host, true).await.unwrap();
    assert!(inbox_rules(&w.app).is_empty());
    assert_eq!(cursor(&w.app, &w.host), 10);
}

#[tokio::test]
async fn a_flood_of_agent_alerts_in_one_sync_is_one_notification() {
    let w = world();
    let heard = heard(&w.app);
    let memory = rule_on(&w.app, "pressure.memory");
    *w.fake.events.lock().unwrap() = vec![event(
        1,
        "alert.started_firing",
        transition(&memory, TransitionKind::StartedFiring, T0),
    )];
    sync_host(&w.app, &w.host, true).await.unwrap();
    assert_eq!(heard.lock().unwrap().len(), 1);

    // Over a page of flapping, read in one later sync.
    let flood: Vec<_> = (2..=700u64)
        .map(|seq| {
            let at = T0 + seq as i64 * 1000;
            if seq % 2 == 0 {
                event(
                    seq,
                    "alert.resolved",
                    transition(&memory, TransitionKind::Resolved, at),
                )
            } else {
                let started = TransitionKind::StartedFiring;
                event(
                    seq,
                    "alert.started_firing",
                    transition(&memory, started, at),
                )
            }
        })
        .collect();
    w.fake.events.lock().unwrap().extend(flood);
    sync_host(&w.app, &w.host, false).await.unwrap();
    assert_eq!(cursor(&w.app, &w.host), 700);
    let heard = heard.lock().unwrap().clone();
    assert_eq!(heard.len(), 2, "{}", heard.len());
    assert!(heard[1].body.starts_with("699 alerts"), "{:?}", heard[1]);
}

#[tokio::test]
async fn a_transition_at_either_end_of_time_folds_without_overflow() {
    // Past the clamp of the events catch-up, the engine itself must not
    // overflow: a panic there would poison the database lock.
    let w = world();
    let memory = rule_on(&w.app, "pressure.memory");
    let at = |kind, at_ms| Transition {
        rule: RuleId::new(&memory),
        subject: SubjectId::new("host"),
        kind,
        at_ms,
        severity: Severity::Warning,
        value: None,
        notify: true,
    };
    let transitions = vec![
        at(TransitionKind::StartedFiring, i64::MIN),
        at(TransitionKind::Resolved, i64::MAX),
    ];
    let (folded, _) = fold_agent(&w.app, &w.host, transitions).unwrap();
    assert_eq!(folded, 2);
    assert_eq!(inbox_rules(&w.app), vec![memory]);
}
