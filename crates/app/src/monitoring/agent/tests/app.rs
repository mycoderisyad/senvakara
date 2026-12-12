//! Through the App with a fake dialer and a fake credential store: the
//! rules push and its version, the wrong secret, the events catch-up by a
//! cursor that survives a reconnect, the fallback when no agent answers,
//! history, and the setup workflow.

use std::sync::{Arc, Mutex};

use senvakara_core::ErrorCode;
use senvakara_monitor_core::protocol::{Event, Request, SecretHash};
use senvakara_monitor_core::rules::{
    RuleId, Severity, SubjectId, Transition, TransitionKind, Value,
};
use serde_json::json;

use super::{pair, point, Fake, Mode};
use crate::agentbin;
use crate::monitoring::agent::history::{history, thin, HistoryPoint, HistoryScope};
use crate::monitoring::agent::secret::{self, secret_name};
use crate::monitoring::agent::setup::{self, AgentOptions, Filled};
use crate::monitoring::agent::sync::sync_host;
use crate::monitoring::agent::transport::{DialFuture, Dialer, Finding, Route, Stream};
use crate::monitoring::agent::{delegated, forget_host, reach, state, AgentState};
use crate::monitoring::alerts::tests::{host, temp_dir, unit};
use crate::monitoring::alerts::{evaluate_round, parse_rule, Round};
use crate::monitoring::connections::tests::FakeVault;
use crate::wfrun::tests::app_in;
use crate::App;

/// Dials the fake agent, or finds what it is told to.
pub(crate) struct Dialler {
    fake: Arc<Fake>,
    pub(crate) finding: Mutex<Option<Finding>>,
    dials: Mutex<u32>,
}

impl Dialer for Dialler {
    fn dial(&self, _host_id: &str) -> DialFuture {
        *self.dials.lock().unwrap() += 1;
        let outcome = match self.finding.lock().unwrap().clone() {
            Some(finding) => Err(finding),
            None => Ok((Box::new(pair(&self.fake)) as Stream, Route::Socket, 1)),
        };
        Box::pin(async move { outcome })
    }

    fn generation(&self, _host_id: &str) -> Option<usize> {
        Some(1)
    }
}

pub(crate) struct World {
    pub(crate) app: Arc<App>,
    pub(crate) host: String,
    unit: String,
    pub(crate) fake: Arc<Fake>,
    pub(crate) vault: Arc<FakeVault>,
    pub(crate) dialler: Arc<Dialler>,
}

/// An app with nginx on one host, a saved write secret the fake accepts.
pub(crate) fn world() -> World {
    let app = app_in(&temp_dir());
    let host = host(&app);
    let shop = app.monitoring_add_app("Shop".into()).unwrap().id;
    let unit = app
        .monitoring_confirm(shop, host.clone(), vec![unit("nginx")])
        .unwrap()[0]
        .id
        .clone();
    let vault = Arc::new(FakeVault::default());
    state(&app).set_vault(vault.clone());
    let fake = Fake::new(Mode::Normal);
    let secret = secret::saved_or_new(vault.as_ref(), &host).unwrap();
    *fake.secret.lock().unwrap() = SecretHash::from_hex(&secret.hash_hex());
    let dialler = Arc::new(Dialler {
        fake: fake.clone(),
        finding: Mutex::new(None),
        dials: Mutex::new(0),
    });
    state(&app).set_dialer(dialler.clone());
    World {
        app,
        host,
        unit,
        fake,
        vault,
        dialler,
    }
}

/// The id of the enabled rule on `signal`.
pub(super) fn rule_on(app: &App, signal: &str) -> String {
    let db = app.state.db.lock().unwrap();
    db.list_rules(None)
        .unwrap()
        .into_iter()
        .find(|row| parse_rule(row).is_ok_and(|r| r.signal.as_str() == signal))
        .unwrap_or_else(|| panic!("no rule on {signal}"))
        .id
}

#[tokio::test]
async fn the_rules_go_to_the_agent_once_and_the_engine_leaves_them_to_it() {
    let w = world();
    let status = sync_host(&w.app, &w.host, true).await.unwrap();
    assert_eq!(status.state, AgentState::Installed, "{status:?}");
    assert_eq!(status.version.as_deref(), Some(agentbin::VERSION));
    let (version, rules) = w.fake.rules.lock().unwrap().clone();
    assert_eq!(version, 1);
    let of = |signal: &str| {
        rules
            .iter()
            .find(|r| r.rule.signal.as_str() == signal)
            .unwrap_or_else(|| panic!("{signal} not pushed: {rules:?}"))
            .clone()
    };
    // The memory rule judges the host, not every unit.
    let memory = of("pressure.memory");
    assert_eq!(memory.subjects, Some(vec![SubjectId::new("host")]));
    let down = of("service.state");
    assert_eq!(
        down.subjects,
        Some(vec![SubjectId::new("unit:nginx.service")])
    );
    // What the agent cannot feed stays here.
    let left = delegated(&w.app);
    assert!(left.contains(memory.rule.id.as_str()));
    assert!(!left.contains(down.rule.id.as_str()));
    assert!(status.rules_unsupported.contains(&down.rule.id.to_string()));
    assert_eq!(status.rules_on_host, left.len());
    assert!(status.rules_note.is_none(), "{status:?}");

    // The same set is not sent again; a changed one gets the next version.
    sync_host(&w.app, &w.host, false).await.unwrap();
    assert_eq!(w.fake.count("rules.put"), 1);
    w.app
        .monitoring_mute_rule(memory.rule.id.to_string(), Some(9_000_000_000_000))
        .unwrap();
    sync_host(&w.app, &w.host, false).await.unwrap();
    assert_eq!(w.fake.count("rules.put"), 2);
    assert_eq!(w.fake.rules.lock().unwrap().0, 2);
    let record = w
        .app
        .state
        .db
        .lock()
        .unwrap()
        .agent_record(&w.host)
        .unwrap()
        .unwrap();
    assert_eq!(record.rules_version, 2);
    assert_eq!(record.agent_version.as_deref(), Some(agentbin::VERSION));
}

#[tokio::test]
async fn a_delegated_rule_is_not_judged_by_the_desktop() {
    let w = world();
    let disk = rule_on(&w.app, "disk.used_percent");
    let mut round = Round::new(1_800_000_000_000);
    round.observe(&w.host, "disk.used_percent", Value::Number(99.0));
    round.skip.insert(disk.clone());
    let db = w.app.state.db.lock().unwrap();
    evaluate_round(&db, &round).unwrap();
    assert!(!db.rule_states().unwrap().iter().any(|s| s.rule_id == disk));
    round.skip.clear();
    evaluate_round(&db, &round).unwrap();
    assert!(db.rule_states().unwrap().iter().any(|s| s.rule_id == disk));
}

#[tokio::test]
async fn a_wrong_secret_keeps_the_rules_on_this_computer() {
    let w = world();
    *w.fake.secret.lock().unwrap() = SecretHash::from_hex(&"ab".repeat(32));
    let status = sync_host(&w.app, &w.host, true).await.unwrap();
    let note = status.rules_note.clone().unwrap_or_default();
    assert!(note.contains("set the agent up again"), "{note}");
    assert!(delegated(&w.app).is_empty());
    assert_eq!(w.fake.rules.lock().unwrap().0, 0);
    // The secret itself never reached the agent in the clear elsewhere:
    // only `rules.put` carries it, and the fake refused it.
    assert_eq!(w.fake.count("rules.put"), 1);
}

#[tokio::test]
async fn without_a_saved_secret_nothing_is_pushed_and_the_status_says_why() {
    let w = world();
    secret::forget(w.vault.as_ref(), &w.host).unwrap();
    let status = sync_host(&w.app, &w.host, true).await.unwrap();
    assert!(!status.secret_saved);
    assert!(status
        .rules_note
        .unwrap_or_default()
        .contains("No write secret"));
    assert_eq!(w.fake.count("rules.put"), 0);
}

pub(super) fn transition(rule: &str, kind: TransitionKind, at_ms: i64) -> serde_json::Value {
    serde_json::to_value(Transition {
        rule: RuleId::new(rule),
        subject: SubjectId::new("host"),
        kind,
        at_ms,
        severity: Severity::Warning,
        value: Some(Value::Number(42.0)),
        notify: true,
    })
    .unwrap()
}

pub(super) fn event(seq: u64, kind: &str, body: serde_json::Value) -> Event {
    Event {
        seq,
        ts: 1_800_000_000 + seq as i64,
        kind: kind.into(),
        body,
    }
}

#[tokio::test]
async fn events_are_folded_once_and_the_cursor_survives_a_reconnect() {
    let w = world();
    let memory = rule_on(&w.app, "pressure.memory");
    let t0 = 1_800_000_000_000;
    *w.fake.events.lock().unwrap() = vec![
        event(
            1,
            "alert.started_firing",
            transition(&memory, TransitionKind::StartedFiring, t0),
        ),
        event(2, "collector.unsupported", json!({"collector": "docker"})),
        event(
            3,
            "alert.resolved",
            transition(&memory, TransitionKind::Resolved, t0 + 600_000),
        ),
        event(
            4,
            "alert.started_firing",
            transition("rule-the-desktop-forgot", TransitionKind::StartedFiring, t0),
        ),
    ];
    sync_host(&w.app, &w.host, true).await.unwrap();
    let inbox = w.app.state.db.lock().unwrap().list_inbox(None).unwrap();
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert_eq!(inbox[0].rule_id, memory);
    assert!(!inbox[0].open);
    let events = |id: &str| w.app.state.db.lock().unwrap().inbox_events(id).unwrap();
    assert_eq!(events(&inbox[0].id).len(), 2);
    let cursor = |app: &App| {
        app.state
            .db
            .lock()
            .unwrap()
            .agent_record(&w.host)
            .unwrap()
            .unwrap()
            .events_cursor
    };
    assert_eq!(cursor(&w.app), 4);

    // A new connection asks from the saved cursor and folds nothing twice.
    forget_host(&w.app, &w.host);
    sync_host(&w.app, &w.host, true).await.unwrap();
    let asked: Vec<u64> = w
        .fake
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter_map(|r| match r {
            Request::EventsSince(p) => Some(p.cursor),
            _ => None,
        })
        .collect();
    assert_eq!(asked.first(), Some(&0));
    assert_eq!(asked.last(), Some(&4));
    assert_eq!(events(&inbox[0].id).len(), 2);
    assert_eq!(*w.dialler.dials.lock().unwrap(), 2);
}

#[tokio::test]
async fn without_an_agent_the_desktop_keeps_its_rules() {
    let w = world();
    *w.dialler.finding.lock().unwrap() = Some(Finding::NotInstalled);
    let status = sync_host(&w.app, &w.host, true).await.unwrap_err();
    assert_eq!(status.state, AgentState::NotInstalled);
    assert!(delegated(&w.app).is_empty());
    // Not asked again within the recheck time, unless forced.
    assert!(reach(&w.app, &w.host, false).await.is_err());
    assert_eq!(*w.dialler.dials.lock().unwrap(), 1);

    // An agent appears, takes the rules, and then its connection breaks.
    *w.dialler.finding.lock().unwrap() = None;
    sync_host(&w.app, &w.host, true).await.unwrap();
    assert!(!delegated(&w.app).is_empty());
    *w.fake.mode.lock().unwrap() = Mode::Truncate;
    let client = reach(&w.app, &w.host, false).await.unwrap();
    let _ = client
        .call::<serde_json::Value>(&Request::AgentInfo, std::time::Duration::from_secs(5))
        .await;
    assert!(client.ended().is_some());
    assert!(
        delegated(&w.app).is_empty(),
        "the desktop judges them again"
    );
}

#[tokio::test]
async fn a_host_that_would_need_the_user_is_unreachable_with_the_reason() {
    let w = world();
    *w.dialler.finding.lock().unwrap() = Some(Finding::NeedsUser("Sign in to web first".into()));
    let statuses = w
        .app
        .monitoring_agent_status(vec![w.host.clone()])
        .await
        .unwrap();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].state, AgentState::Unreachable);
    assert_eq!(statuses[0].sentence, "Sign in to web first");
}

#[tokio::test]
async fn history_reads_the_tiers_in_units_and_thins_them() {
    let w = world();
    // cpu.percent is kept in hundredths.
    *w.fake.points.lock().unwrap() = (0..10).map(|i| point(1000 + 60 * i, 100 * i)).collect();
    let scope = HistoryScope::Host {
        host_id: w.host.clone(),
    };
    let view = history(
        &w.app,
        scope.clone(),
        vec!["cpu.percent".into()],
        0,
        4000,
        5,
    )
    .await
    .unwrap();
    assert!(view.unavailable.is_none(), "{view:?}");
    let series = &view.series[0];
    assert_eq!(series.series, "host/cpu.percent");
    assert_eq!(series.tier.as_deref(), Some("1m"));
    assert_eq!(series.points.len(), 5);
    assert_eq!(series.step_secs, 120);
    assert_eq!((series.points[0].min, series.points[0].max), (0.0, 1.0));
    assert!((series.points[0].mean - 0.5).abs() < 1e-9);

    let unit = HistoryScope::Component {
        component_id: w.unit.clone(),
    };
    history(&w.app, unit, vec!["memory.used".into()], 0, 4000, 100)
        .await
        .unwrap();
    let names: Vec<String> = w
        .fake
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter_map(|r| match r {
            Request::SeriesRead(p) => Some(p.name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        names.last().map(String::as_str),
        Some("unit:nginx.service/memory.used")
    );

    let bad = history(&w.app, scope.clone(), vec!["cpu.percent".into()], 10, 5, 5).await;
    assert_eq!(bad.unwrap_err().code, ErrorCode::InvalidInput);
    let odd = history(&w.app, scope.clone(), vec!["cpu percent;".into()], 0, 5, 5).await;
    assert_eq!(odd.unwrap_err().code, ErrorCode::InvalidInput);

    *w.dialler.finding.lock().unwrap() = Some(Finding::NotInstalled);
    forget_host(&w.app, &w.host);
    let none = history(&w.app, scope, vec!["cpu.percent".into()], 0, 4000, 5)
        .await
        .unwrap();
    assert!(none.series.is_empty());
    assert!(none.unavailable.unwrap().contains("not installed"));
}

#[test]
fn thinning_keeps_the_extremes_and_weights_the_mean() {
    let p = |ts, min, max, mean, count| HistoryPoint {
        ts,
        min,
        max,
        mean,
        count,
    };
    let points = vec![
        p(0, 1.0, 3.0, 2.0, 1),
        p(60, 0.0, 9.0, 5.0, 3),
        p(120, 4.0, 4.0, 4.0, 1),
    ];
    assert_eq!(thin(points.clone(), 10), points);
    let one = thin(points, 1);
    assert_eq!(one.len(), 1);
    assert_eq!(
        (one[0].ts, one[0].min, one[0].max, one[0].count),
        (0, 0.0, 9.0, 5)
    );
    assert!((one[0].mean - (2.0 + 15.0 + 4.0) / 5.0).abs() < 1e-9);
}

#[test]
fn thinning_counts_an_agent_cannot_overflow() {
    let p = |ts| HistoryPoint {
        ts,
        min: 1.0,
        max: 1.0,
        mean: 1.0,
        count: u32::MAX,
    };
    let one = thin(vec![p(0), p(60)], 1);
    assert_eq!(one[0].count, u32::MAX);
    assert!((one[0].mean - 1.0).abs() < 1e-9);
}

#[tokio::test]
async fn a_history_span_from_the_start_to_the_end_of_time_is_refused() {
    let w = world();
    let scope = HistoryScope::Host {
        host_id: w.host.clone(),
    };
    let signals = vec!["cpu.percent".into()];
    let all = history(&w.app, scope, signals, i64::MIN, i64::MAX, 5).await;
    assert_eq!(all.unwrap_err().code, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn the_agent_workflow_checks_out_and_holds_only_the_secrets_hash() {
    let w = world();
    let saved = secret::saved(w.vault.as_ref(), &w.host).unwrap().unwrap();
    let filled = Filled {
        agent_sha256: "a".repeat(64),
        secret_sha256: saved.hash_hex(),
    };
    let graph = setup::graph(&w.host, &AgentOptions::default(), &filled);
    let checked = senvakara_workflow::validate(&graph, crate::workflows::catalog())
        .unwrap_or_else(|problems| panic!("{problems:?}"));
    assert!(checked
        .iter()
        .any(|n| n.module == setup::MODULE && n.needs_root));
    let json = serde_json::to_string(&graph).unwrap();
    let raw = w.vault.entries.lock().unwrap()[&secret_name(&w.host)].clone();
    assert!(!json.contains(&raw));
    assert!(json.contains(&saved.hash_hex()));
    let bad = AgentOptions {
        sample_interval_secs: 7,
        ..AgentOptions::default()
    };
    let refused = setup::install(
        &w.app,
        vec![w.host.clone()],
        bad,
        None,
        Default::default(),
        Arc::new(|_| true),
    )
    .await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidInput);

    // Saved once per host, found again by what it holds.
    let id = {
        let db = w.app.state.db.lock().unwrap();
        crate::workflows::save(&db, None, "Anything".into(), &graph)
            .unwrap()
            .id
    };
    let db = w.app.state.db.lock().unwrap();
    assert_eq!(setup::find(&db, &w.host).unwrap(), Some(id));
    assert_eq!(setup::find(&db, "another-host").unwrap(), None);
}

#[tokio::test]
async fn forgetting_the_agent_drops_the_secret_and_the_record() {
    let w = world();
    sync_host(&w.app, &w.host, true).await.unwrap();
    w.app.monitoring_agent_forget(w.host.clone()).unwrap();
    assert!(secret::saved(w.vault.as_ref(), &w.host).unwrap().is_none());
    let db = w.app.state.db.lock().unwrap();
    assert!(db.agent_record(&w.host).unwrap().is_none());
    drop(db);
    assert!(delegated(&w.app).is_empty());
}

#[tokio::test]
async fn deleting_the_host_forgets_its_agent_secret() {
    let w = world();
    sync_host(&w.app, &w.host, true).await.unwrap();
    w.app.host_delete(w.host.clone()).await.unwrap();
    assert!(secret::saved(w.vault.as_ref(), &w.host).unwrap().is_none());
    let db = w.app.state.db.lock().unwrap();
    assert!(db.agent_record(&w.host).unwrap().is_none());
    drop(db);
    assert!(delegated(&w.app).is_empty());
}
