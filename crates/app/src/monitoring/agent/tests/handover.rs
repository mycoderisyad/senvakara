//! A rule changing hands between the desktop and a host's agent: an alert
//! one side announced is not announced again by the other, and the desktop
//! takes a rule back from where the agent left it.

use std::sync::{Arc, Mutex};

use senvakara_monitor_core::rules::{RuleState, TransitionKind, Value};

use super::app::{event, rule_on, transition, world};
use crate::monitoring::agent::sync::sync_host;
use crate::monitoring::agent::{delegated, forget_host};
use crate::monitoring::alerts::{fold_rounds, Notification, Round};
use crate::App;

const T0: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;

fn heard(app: &App) -> Arc<Mutex<Vec<Notification>>> {
    let heard: Arc<Mutex<Vec<Notification>>> = Arc::default();
    let into = heard.clone();
    app.monitoring_set_notifier(Arc::new(move |n| {
        into.lock().unwrap().push(n);
        true
    }));
    heard
}

/// The desktop's own round of the host's memory pressure at `at_ms`,
/// leaving out what the agent evaluates.
fn pressure(app: &App, host: &str, at_ms: i64, percent: f64) {
    let mut round = Round::new(at_ms);
    round.observe(host, "pressure.memory", Value::Number(percent));
    round.skip = delegated(app);
    fold_rounds(app, vec![round], false).unwrap();
}

fn state_of(app: &App, rule: &str, subject: &str) -> Option<RuleState> {
    let db = app.state.db.lock().unwrap();
    let row = db
        .rule_states()
        .unwrap()
        .into_iter()
        .find(|s| s.rule_id == rule && s.subject == subject)?;
    serde_json::from_str(&row.state_json).ok()
}

fn open_entries(app: &App, rule: &str) -> usize {
    let db = app.state.db.lock().unwrap();
    let inbox = db.list_inbox(None).unwrap();
    inbox.iter().filter(|e| e.rule_id == rule && e.open).count()
}

#[tokio::test]
async fn an_alert_the_desktop_announced_is_not_announced_again_when_the_agent_takes_its_rule() {
    let w = world();
    let heard = heard(&w.app);
    let memory = rule_on(&w.app, "pressure.memory");
    pressure(&w.app, &w.host, T0, 50.0);
    pressure(&w.app, &w.host, T0 + 6 * MINUTE, 50.0);
    assert_eq!(heard.lock().unwrap().len(), 1, "the desktop fired");

    // The agent takes the rule and, from its own fresh state, fires it too.
    *w.fake.events.lock().unwrap() = vec![event(
        1,
        "alert.started_firing",
        transition(&memory, TransitionKind::StartedFiring, T0 + 12 * MINUTE),
    )];
    sync_host(&w.app, &w.host, true).await.unwrap();
    assert!(delegated(&w.app).contains(&memory));
    let heard = heard.lock().unwrap().clone();
    assert_eq!(heard.len(), 1, "announced twice: {heard:?}");
    assert_eq!(open_entries(&w.app, &memory), 1);
}

#[tokio::test]
async fn an_alert_the_agent_resolved_is_not_resolved_again_when_the_desktop_takes_its_rule_back() {
    let w = world();
    let heard = heard(&w.app);
    let memory = rule_on(&w.app, "pressure.memory");
    pressure(&w.app, &w.host, T0, 50.0);
    pressure(&w.app, &w.host, T0 + 6 * MINUTE, 50.0);
    *w.fake.events.lock().unwrap() = vec![event(
        1,
        "alert.resolved",
        transition(&memory, TransitionKind::Resolved, T0 + 20 * MINUTE),
    )];
    sync_host(&w.app, &w.host, true).await.unwrap();
    assert_eq!(heard.lock().unwrap().len(), 2, "started, then resolved");
    assert_eq!(open_entries(&w.app, &memory), 0);

    // The agent goes away: the desktop judges the rule again.
    forget_host(&w.app, &w.host);
    pressure(&w.app, &w.host, T0 + 30 * MINUTE, 1.0);
    let heard = heard.lock().unwrap().clone();
    assert_eq!(heard.len(), 2, "resolved twice: {heard:?}");
    let state = state_of(&w.app, &memory, &w.host).unwrap();
    assert!(!state.is_firing(), "{state:?}");
}

#[tokio::test]
async fn an_alert_the_agent_left_firing_is_resolved_by_the_desktop_once_it_takes_the_rule_back() {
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
    assert_eq!(open_entries(&w.app, &memory), 1);

    // The agent goes away while its alert fires; the pressure is gone.
    forget_host(&w.app, &w.host);
    pressure(&w.app, &w.host, T0 + 10 * MINUTE, 1.0);
    assert_eq!(open_entries(&w.app, &memory), 0, "left open for good");
    assert_eq!(heard.lock().unwrap().len(), 2, "the resolve is told");
}

#[tokio::test]
async fn the_disk_rule_stays_on_this_computer() {
    // The desktop judges the root file system as the host's one subject;
    // the agent judges every disk on its own, so the two cannot hand an
    // alert over.
    let w = world();
    let disk = rule_on(&w.app, "disk.used_percent");
    sync_host(&w.app, &w.host, true).await.unwrap();
    let (_, rules) = w.fake.rules.lock().unwrap().clone();
    assert!(
        !rules.iter().any(|r| r.rule.id.as_str() == disk),
        "{rules:?}"
    );
    assert!(!delegated(&w.app).contains(&disk));
}
