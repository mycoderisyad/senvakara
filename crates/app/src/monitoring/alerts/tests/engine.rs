//! The engine: a flapping check makes one inbox entry, signals no source
//! gives are never judged, the live mapping, the notifier's wording and
//! catch-up summary, acknowledge stopping reminders, and a provider poll
//! firing a failed deploy with a jump to that deployment.

use std::sync::{Arc, Mutex};

use senvakara_adapters_providers::{DeployState, Listed};
use senvakara_monitor_core::procfs::Metrics;
use senvakara_monitor_core::rules::{RuleState, Severity, Value};
use senvakara_storage::ConnectionSave;

use super::{host, temp_dir, unit};
use crate::monitoring::alerts::engine::{evaluate_round, poll_providers, process};
use crate::monitoring::alerts::notify::{notifications, AlertNotice, JumpTarget, NoticeKind};
use crate::monitoring::alerts::observe::{from_live, Round};
use crate::monitoring::connections::tests::{FakeVault, TOKEN};
use crate::monitoring::connections::vault::{secret_name, Vault};
use crate::monitoring::providers::tests::{deployment, Fake};
use crate::monitoring::views::{ComponentUse, LiveEvent, UseState};
use crate::monitoring::{ComponentPick, Notification};
use crate::wfrun::tests::app_in;
use crate::App;

const T0: i64 = 1_800_000_000_000;
const SEC: i64 = 1000;
const MIN: i64 = 60 * SEC;

fn state_round(at: i64, states: &[(&str, &str)]) -> Round {
    let mut round = Round::new(at);
    for (subject, word) in states {
        round.observe(subject, "service.state", Value::Text((*word).into()));
    }
    round
}

/// An app with units on one host; returns (app, app id, unit ids).
fn shop(names: &[&str]) -> (Arc<App>, String, Vec<String>) {
    let app = app_in(&temp_dir());
    let web = host(&app);
    let shop = app.monitoring_add_app("Shop".into()).unwrap().id;
    let picks = names.iter().map(|n| unit(n)).collect();
    let units = app
        .monitoring_confirm(shop.clone(), web, picks)
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    (app, shop, units)
}

#[tokio::test]
async fn a_flapping_service_makes_one_inbox_entry() {
    let (app, shop, units) = shop(&["nginx"]);
    let nginx = units[0].as_str();
    let db = app.state.db.lock().unwrap();
    let mut started = 0;
    for round in 0..5 {
        let t = T0 + round * 10 * MIN;
        for (at, word) in [
            (t, "inactive"),
            (t + 61 * SEC, "inactive"),
            (t + 2 * MIN, "running"),
        ] {
            let fired = evaluate_round(&db, &state_round(at, &[(nginx, word)])).unwrap();
            started += fired.len();
        }
    }
    assert_eq!(started, 10, "five starts and five resolves");
    let inbox = db.list_inbox(Some(&shop)).unwrap();
    assert_eq!(inbox.len(), 1);
    assert!(!inbox[0].open);
    let entry: senvakara_monitor_core::rules::InboxEntry =
        serde_json::from_str(&inbox[0].entry_json).unwrap();
    assert_eq!(entry.fired, 5);
    assert_eq!(db.inbox_events(&inbox[0].id).unwrap().len(), 10);
}

#[tokio::test]
async fn a_signal_no_source_gives_is_never_judged() {
    let (app, _shop, _units) = shop(&["nginx"]);
    let db = app.state.db.lock().unwrap();
    let host_id = db
        .list_rules(None)
        .unwrap()
        .into_iter()
        .find_map(|r| r.host_id)
        .unwrap();
    let mut round = Round::new(T0);
    round.observe(&host_id, "disk.used_percent", Value::Number(50.0));
    evaluate_round(&db, &round).unwrap();
    // Sixteen minutes of failed reads: the disk rule enters No data,
    // memory pressure (an agent signal) stays untouched.
    let mut silent = Round::new(T0 + 16 * MIN);
    for signal in ["disk.used_percent", "cpu.percent", "memory.used", "load.1m"] {
        silent.silence(&host_id, signal);
    }
    let fired = evaluate_round(&db, &silent).unwrap();
    assert_eq!(fired.len(), 1);
    assert!(fired[0]
        .rule
        .id
        .as_str()
        .starts_with("default.disk_nearly_full"));
    let states = db.rule_states().unwrap();
    assert_eq!(states.len(), 1);
    assert!(states[0].rule_id.starts_with("default.disk_nearly_full"));
}

#[test]
fn live_reads_map_to_rule_signals_and_failures_to_silence() {
    let metrics = Metrics {
        disk_used: 95,
        disk_total: 100,
        cpu_percent: Some(12.0),
        ..Metrics::default()
    };
    let gone = |id: &str| ComponentUse {
        component_id: id.into(),
        host_id: "h1".into(),
        state: UseState::Gone,
        reason: None,
        cpu_percent: None,
        memory_bytes: None,
        memory_limit: None,
        pids: None,
        read_bytes_per_sec: None,
        write_bytes_per_sec: None,
        approximate: false,
    };
    let kinds = [
        ("c1".to_string(), "service.container".to_string()),
        ("c2".to_string(), "service.systemd".to_string()),
    ]
    .into_iter()
    .collect();
    let on_host = [("h1".to_string(), vec!["c1".to_string()])]
        .into_iter()
        .collect();
    let mut round = Round::new(T0);
    let read = LiveEvent::Read {
        host_id: "h1".into(),
        metrics,
        components: vec![gone("c1"), gone("c2")],
    };
    from_live(&read, &kinds, &on_host, &mut round);
    let get = |s: &str, sig: &str| {
        round
            .observed
            .get(&(s.to_string(), sig.to_string()))
            .cloned()
    };
    assert_eq!(get("h1", "disk.used_percent"), Some(Value::Number(95.0)));
    assert_eq!(
        get("c1", "service.state"),
        Some(Value::Text("exited".into()))
    );
    assert_eq!(
        get("c2", "service.state"),
        Some(Value::Text("inactive".into()))
    );
    assert_eq!(get("h1", "pressure.memory"), None);

    let mut failed = Round::new(T0);
    let event = LiveEvent::Failed {
        host_id: "h1".into(),
        reason: "timeout".into(),
        retry_in_secs: 10,
    };
    from_live(&event, &kinds, &on_host, &mut failed);
    assert!(failed
        .silent
        .contains(&("c1".into(), "service.state".into())));
    let mut skipped = Round::new(T0);
    let event = LiveEvent::Skipped {
        host_id: "h1".into(),
        reason: "needs a password".into(),
        prompted: false,
    };
    from_live(&event, &kinds, &on_host, &mut skipped);
    assert!(skipped.is_empty());
}

#[test]
fn notifications_hide_details_when_asked_and_sum_up_a_catch_up() {
    let notice = |app: &str, kind| AlertNotice {
        app_id: format!("id-{app}"),
        app: app.into(),
        rule: "Service down".into(),
        severity: Severity::Critical,
        subject: "nginx".into(),
        kind,
        at_ms: T0,
        target: JumpTarget::Security {
            app_id: "a".into(),
            component_id: "c".into(),
        },
    };
    let one = notifications(&[notice("Shop", NoticeKind::Started)], false, false);
    assert_eq!(one[0].title, "Service down: nginx");
    assert_eq!(one[0].body, "Started in Shop.");
    let generic = notifications(&[notice("Shop", NoticeKind::Resolved)], true, false);
    assert_eq!(generic[0].body, "1 alert resolved in Shop");
    assert!(!generic[0].title.contains("nginx"));
    let batch = [
        notice("Shop", NoticeKind::Started),
        notice("Blog", NoticeKind::Repeat),
        notice("Shop", NoticeKind::NoData),
    ];
    let summed = notifications(&batch, false, true);
    assert_eq!(summed.len(), 1);
    assert_eq!(summed[0].body, "3 alerts in Shop, Blog");
    assert_eq!(notifications(&batch, false, false).len(), 3);
}

#[tokio::test]
async fn the_notifier_hears_a_summary_first_then_each_alert_and_acknowledge_stops_reminders() {
    let (app, shop, units) = shop(&["nginx", "api"]);
    let heard: Arc<Mutex<Vec<Notification>>> = Arc::default();
    let into = heard.clone();
    app.monitoring_set_notifier(Arc::new(move |n| {
        into.lock().unwrap().push(n);
        true
    }));
    let both = |at: i64, word: &str| {
        state_round(at, &[(units[0].as_str(), word), (units[1].as_str(), word)])
    };
    process(&app, both(T0, "inactive"));
    process(&app, both(T0 + 61 * SEC, "inactive"));
    assert_eq!(heard.lock().unwrap().len(), 1);
    assert_eq!(heard.lock().unwrap()[0].body, "2 alerts in Shop");

    process(
        &app,
        state_round(T0 + 2 * MIN, &[(units[0].as_str(), "running")]),
    );
    assert_eq!(heard.lock().unwrap()[1].body, "Resolved in Shop.");
    assert_eq!(heard.lock().unwrap()[1].title, "Service down: nginx");

    // One entry per rule, and each unit has its own rule: open one first.
    let inbox = app.monitoring_inbox(Some(shop.clone())).unwrap();
    assert_eq!(inbox.len(), 2);
    assert!(inbox[0].open && !inbox[1].open);
    assert_eq!(inbox[0].firing, vec![units[1].clone()]);
    assert!(matches!(
        inbox[0].target,
        Some(JumpTarget::Log { ref source, .. }) if source == "service"
    ));
    assert_eq!(app.monitoring_unread().unwrap()[0].unread, 2);
    app.monitoring_acknowledge(inbox[0].id.clone()).unwrap();
    assert_eq!(app.monitoring_unread().unwrap()[0].unread, 1);
    let states = app.state.db.lock().unwrap().rule_states().unwrap();
    let api: RuleState = states
        .iter()
        .find(|s| s.subject == units[1])
        .map(|s| serde_json::from_str(&s.state_json).unwrap())
        .unwrap();
    assert!(api.is_firing());

    // An hour later the reminder would be due; acknowledged, it stays quiet.
    let before = heard.lock().unwrap().len();
    process(
        &app,
        state_round(T0 + 2 * 60 * MIN, &[(units[1].as_str(), "inactive")]),
    );
    assert_eq!(heard.lock().unwrap().len(), before);
    assert!(app.monitoring_alerts_catch_up().unwrap().is_some());
    let events = app.monitoring_inbox_events(inbox[0].id.clone()).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].subject, units[1]);
}

#[tokio::test]
async fn a_failed_deploy_from_a_provider_poll_opens_an_entry_at_that_deployment() {
    let app = app_in(&temp_dir());
    let vault = Arc::new(FakeVault::default());
    let fake = Arc::new(Fake::default());
    *fake.vercel.lock().unwrap() = Some(Ok(Listed {
        items: vec![deployment("dpl_9", DeployState::Failed, T0)],
        more: false,
    }));
    let service = &app.monitor.service;
    service.connections.set_vault(vault.clone());
    service.providers.set_api(fake);
    let conn = senvakara_storage::new_connection_id();
    app.state
        .db
        .lock()
        .unwrap()
        .add_connection(&ConnectionSave {
            id: conn.clone(),
            provider: "vercel".into(),
            name: "Team".into(),
            scope: None,
            outcome: "ok".into(),
            note: None,
        })
        .unwrap();
    vault.put(&secret_name(&conn), TOKEN).unwrap();
    let shop = app.monitoring_add_app("Shop".into()).unwrap().id;
    let site = app
        .monitoring_add_provider_component(
            shop.clone(),
            Some(conn),
            ComponentPick {
                kind: "provider_deployment".into(),
                name: "Site".into(),
                locator: "vercel:prj_1".into(),
            },
        )
        .unwrap();
    poll_providers(&app, None);
    let inbox = app.monitoring_inbox(Some(shop)).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].rule_name, "Failed deploy");
    assert_eq!(
        inbox[0].target,
        Some(JumpTarget::Deploy {
            app_id: inbox[0].app_id.clone(),
            component_id: site.id,
            deployment: Some("dpl_9".into()),
        })
    );
}
