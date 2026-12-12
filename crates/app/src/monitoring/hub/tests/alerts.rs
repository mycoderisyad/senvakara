//! Hub events and signals in the alert engine: caught up by the agent's
//! cursor, judged once, and an issue alert that opens the issue.

use senvakara_monitor_core::model::{ComponentKind, Source};
use senvakara_monitor_core::protocol::{Event, HubSignal, Role};
use senvakara_monitor_core::rules::Value;
use senvakara_storage::ComponentSave;
use serde_json::json;

use super::{endpoint, hub_world};
use crate::monitoring::alerts::{seed_quietly, JumpTarget};
use crate::monitoring::connections::now_ms;

fn event(seq: u64, ts: i64, kind: &str, body: serde_json::Value) -> Event {
    Event {
        seq,
        ts,
        kind: kind.into(),
        body,
    }
}

fn issue(project_id: i64, issue_id: i64) -> serde_json::Value {
    json!({
        "project_id": project_id, "issue_id": issue_id, "title": "TypeError",
        "culprit": "pay", "level": "error", "count": 1
    })
}

#[tokio::test]
async fn hub_events_are_judged_once_and_an_issue_alert_opens_the_issue() {
    let w = hub_world(&[Role::HubUptime, Role::HubErrors]);
    let site = endpoint(&w);
    w.app
        .monitoring_hub_link_check("c1".into(), Some(site.id.clone()))
        .unwrap();
    let shop = w.app.monitoring_add_app("Shop errors".into()).unwrap().id;
    let created = w
        .app
        .monitoring_hub_create_project("Checkout".into(), Some(shop.clone()))
        .await
        .unwrap();
    let project = created.project.id;
    let component = created.component.unwrap().id;
    let now = now_ms() / 1000;
    *w.fake.events.lock().unwrap() = vec![
        event(
            1,
            now - 120,
            "hub.incident.opened",
            json!({"check_id": "c1", "name": "Shop", "incident": {}}),
        ),
        // The first newest issue is a baseline; the next one is new.
        event(2, now - 110, "hub.issue.new", issue(project, 41)),
        event(3, now - 100, "hub.issue.new", issue(project, 42)),
        event(
            4,
            now - 90,
            "hub.incident.opened",
            json!({"check_id": "unlinked"}),
        ),
    ];
    w.app.monitoring_hub_sync().await.unwrap();

    let inbox = w.app.monitoring_inbox(None).unwrap();
    let down = inbox
        .iter()
        .find(|e| e.rule_name == "Endpoint down")
        .unwrap_or_else(|| panic!("{inbox:?}"));
    assert!(down.open);
    assert_eq!(down.firing, vec![site.id.clone()]);
    let new = inbox
        .iter()
        .find(|e| e.rule_name == "New issue")
        .unwrap_or_else(|| panic!("{inbox:?}"));
    assert_eq!(
        new.target,
        Some(JumpTarget::Issue {
            app_id: shop,
            component_id: component,
            issue: Some("42".into()),
        })
    );
    let count = |id: &str| w.app.monitoring_inbox_events(id.into()).unwrap().len();
    let (down_events, new_events) = (count(&down.id), count(&new.id));

    // Caught up from the saved cursor: nothing is judged twice.
    w.app.monitoring_hub_sync().await.unwrap();
    assert_eq!(count(&down.id), down_events);
    assert_eq!(count(&new.id), new_events);
    let asked = w.fake.count("events.since");
    assert!(asked >= 2, "{asked}");
}

/// The signals of the hub's default rules; the hub's agent feeds none.
const HUB_SIGNALS: [&str; 5] = [
    "uptime.status",
    "tls.days_left",
    "errors.events_5m",
    "errors.newest_issue",
    "errors.newest_regression",
];

/// The desktop alone judges the hub's rules: they never go to the hub's
/// agent, even for components placed on the hub's own host, so an
/// incident is one alert with one event, not two. (The agent's side of
/// this is `rules::tests` in `senvakara-agent`.)
#[tokio::test]
async fn a_hub_incident_is_one_alert_judged_by_the_desktop_alone() {
    let w = hub_world(&[Role::HubUptime, Role::HubErrors]);
    let site = endpoint(&w);
    {
        let mut db = w.app.state.db.lock().unwrap();
        let on_hub = |kind: ComponentKind, locator: &str| ComponentSave {
            app_id: site.app_id.clone(),
            name: format!("{kind} on the hub"),
            kind: kind.as_str().to_string(),
            host_id: Some(w.host.clone()),
            locator: locator.into(),
            sources: vec![Source::Hub.as_str().to_string()],
        };
        let added = db
            .add_components(&[
                on_hub(ComponentKind::WebEndpoint, "https://hub.example.org"),
                on_hub(ComponentKind::ErrorProject, "999"),
            ])
            .unwrap();
        seed_quietly(&mut db, &added);
    }
    w.app
        .monitoring_hub_link_check("c1".into(), Some(site.id.clone()))
        .unwrap();
    *w.fake.events.lock().unwrap() = vec![event(
        1,
        now_ms() / 1000 - 60,
        "hub.incident.opened",
        json!({"check_id": "c1"}),
    )];
    w.app.monitoring_hub_sync().await.unwrap();

    assert!(w.fake.count("rules.put") >= 1);
    let pushed = w.fake.rules.lock().unwrap().1.clone();
    for rule in &pushed {
        assert!(
            !HUB_SIGNALS.contains(&rule.rule.signal.as_str()),
            "{} went to the hub's agent",
            rule.rule.id
        );
    }
    let inbox = w.app.monitoring_inbox(None).unwrap();
    let down: Vec<_> = inbox
        .iter()
        .filter(|e| e.rule_name == "Endpoint down")
        .collect();
    assert_eq!(down.len(), 1, "{inbox:?}");
    assert_eq!(down[0].firing, vec![site.id.clone()]);
    let events = w.app.monitoring_inbox_events(down[0].id.clone()).unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
}

#[tokio::test]
async fn the_hubs_signals_resolve_what_its_events_opened() {
    let w = hub_world(&[Role::HubUptime]);
    let site = endpoint(&w);
    w.app
        .monitoring_hub_link_check("c1".into(), Some(site.id.clone()))
        .unwrap();
    let now = now_ms() / 1000;
    *w.fake.events.lock().unwrap() = vec![event(
        1,
        now - 60,
        "hub.incident.opened",
        json!({"check_id": "c1"}),
    )];
    *w.fake.hub.signals.lock().unwrap() = vec![HubSignal {
        subject: "c1".into(),
        signal: "uptime.status".into(),
        value: Value::Text("up".into()),
    }];
    w.app.monitoring_hub_sync().await.unwrap();
    let inbox = w.app.monitoring_inbox(None).unwrap();
    let down = inbox
        .iter()
        .find(|e| e.rule_name == "Endpoint down")
        .unwrap_or_else(|| panic!("{inbox:?}"));
    assert!(!down.open, "{down:?}");
    assert_eq!(w.fake.count("hub.signals"), 1);
}

#[tokio::test]
async fn events_of_a_host_that_is_not_the_hub_are_left_alone() {
    let w = hub_world(&[Role::HubUptime]);
    let site = endpoint(&w);
    w.app
        .monitoring_hub_link_check("c1".into(), Some(site.id.clone()))
        .unwrap();
    let events = vec![event(
        1,
        1,
        "hub.incident.opened",
        json!({"check_id": "c1"}),
    )];
    let folded = crate::monitoring::hub::fold_events(&w.app, "another-host", &events, false);
    assert_eq!(folded.unwrap(), 0);
    assert!(w.app.monitoring_inbox(None).unwrap().is_empty());
}
