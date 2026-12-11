//! Rules through the App: a new component gets its defaults once, host
//! rules once per app and host, the backfill of older components, a removed
//! default stays removed until reset, and edits, mutes and versions.

use std::path::PathBuf;

use senvakara_monitor_core::rules::{Condition, Origin, RuleState, Severity};
use senvakara_storage::{ComponentSave, Db, HostUpsert, Protocol, SshAuth};

use super::*;
use crate::monitoring::ComponentPick;
use crate::wfrun::tests::app_in;
use crate::App;

mod engine;

pub(super) fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("sv-alerts-{}", uuid::Uuid::new_v4()))
}

pub(super) fn host(app: &App) -> String {
    let mut db = app.state.db.lock().unwrap();
    db.create_host(&HostUpsert {
        display_name: "web".into(),
        os_family: "linux".into(),
        protocol: Protocol::Ssh,
        address: "192.0.2.50".into(),
        port: 22,
        username: "deploy".into(),
        auth: SshAuth::Agent,
        group_name: None,
        tags: Vec::new(),
        startup_snippet: None,
    })
    .unwrap()
    .id
}

pub(super) fn unit(name: &str) -> ComponentPick {
    ComponentPick {
        kind: "service.systemd".into(),
        name: name.into(),
        locator: format!("{name}.service"),
    }
}

fn keys(views: &[RuleView]) -> Vec<String> {
    let mut keys: Vec<String> = views
        .iter()
        .map(|v| v.default_key.clone().unwrap_or_default())
        .collect();
    keys.sort();
    keys
}

#[tokio::test]
async fn a_new_component_gets_its_defaults_once_and_host_rules_once_per_app() {
    let app = app_in(&temp_dir());
    let web = host(&app);
    let shop = app.monitoring_add_app("Shop".into()).unwrap().id;
    let blog = app.monitoring_add_app("Blog".into()).unwrap().id;
    app.monitoring_confirm(shop.clone(), web.clone(), vec![unit("nginx")])
        .unwrap();
    app.monitoring_confirm(shop.clone(), web.clone(), vec![unit("nginx"), unit("api")])
        .unwrap();
    app.monitoring_confirm(blog.clone(), web.clone(), vec![unit("ghost")])
        .unwrap();
    let rules = app.monitoring_rules(shop.clone()).unwrap();
    // service_down and restart_loop per unit, five host rules once.
    assert_eq!(rules.len(), 2 * 2 + 5, "{:?}", keys(&rules));
    let host_rules: Vec<_> = rules.iter().filter(|r| r.host_id.is_some()).collect();
    assert_eq!(host_rules.len(), 5);
    assert!(host_rules
        .iter()
        .all(|r| r.rule.id.as_str().ends_with(&format!(".app:{shop}"))));
    assert_eq!(app.monitoring_rules(blog).unwrap().len(), 2 + 5);
    for view in &rules {
        assert_eq!(view.rule.version, 1);
        assert!(matches!(view.rule.origin, Origin::Default { .. }));
    }
}

#[tokio::test]
async fn components_added_before_rules_get_theirs_once_from_the_backfill() {
    let app = app_in(&temp_dir());
    let shop = app.monitoring_add_app("Shop".into()).unwrap().id;
    // As a v11 database had it: a component without any rule.
    app.state
        .db
        .lock()
        .unwrap()
        .add_components(&[ComponentSave {
            app_id: shop.clone(),
            name: "acme/shop".into(),
            kind: "repository".into(),
            host_id: None,
            locator: "github:acme/shop".into(),
            sources: vec!["provider".into()],
        }])
        .unwrap();
    let first = app.monitoring_rules(shop.clone()).unwrap();
    assert_eq!(keys(&first), ["critical_dependency_alert", "failed_ci_run"]);
    assert_eq!(app.monitoring_rules(shop).unwrap(), first);
}

#[tokio::test]
async fn a_removed_default_stays_removed_until_it_is_reset() {
    let app = app_in(&temp_dir());
    let web = host(&app);
    let shop = app.monitoring_add_app("Shop".into()).unwrap().id;
    app.monitoring_confirm(shop.clone(), web.clone(), vec![unit("nginx")])
        .unwrap();
    let rules = app.monitoring_rules(shop.clone()).unwrap();
    let down = rules
        .iter()
        .find(|r| r.default_key.as_deref() == Some("service_down"))
        .unwrap()
        .rule
        .id
        .to_string();
    app.monitoring_remove_rule(down.clone()).unwrap();
    app.monitoring_confirm(shop.clone(), web.clone(), vec![unit("nginx")])
        .unwrap();
    let after = app.monitoring_rules(shop.clone()).unwrap();
    assert_eq!(after.len(), rules.len() - 1);
    let removed = app.monitoring_removed_defaults(shop.clone()).unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].name, "Service down");

    let back = app.monitoring_reset_rule(shop.clone(), down).unwrap();
    assert_eq!(back.rule.name, "Service down");
    assert!(app
        .monitoring_removed_defaults(shop.clone())
        .unwrap()
        .is_empty());
    assert_eq!(app.monitoring_rules(shop).unwrap().len(), rules.len());
}

#[tokio::test]
async fn an_edit_raises_the_version_survives_a_restart_and_a_reset_undoes_it() {
    let dir = temp_dir();
    let app = app_in(&dir);
    let web = host(&app);
    let shop = app.monitoring_add_app("Shop".into()).unwrap().id;
    app.monitoring_confirm(shop.clone(), web, vec![unit("nginx")])
        .unwrap();
    let disk = app
        .monitoring_rules(shop.clone())
        .unwrap()
        .into_iter()
        .find(|r| r.default_key.as_deref() == Some("disk_nearly_full"))
        .unwrap()
        .rule;
    let edited = app
        .monitoring_edit_rule(
            disk.id.to_string(),
            RuleEdit {
                condition: Some(Condition::Above { value: 80.0 }),
                severity: Some(Severity::Critical),
                ..RuleEdit::default()
            },
        )
        .unwrap();
    assert_eq!(edited.rule.version, 2);
    let same = app
        .monitoring_edit_rule(disk.id.to_string(), RuleEdit::default())
        .unwrap();
    assert_eq!(same.rule.version, 2);
    let muted = app
        .monitoring_mute_rule(disk.id.to_string(), Some(9_000_000_000_000))
        .unwrap();
    assert_eq!(muted.rule.version, 2);
    assert_eq!(muted.rule.muted_until_ms, Some(9_000_000_000_000));
    let bad = RuleEdit {
        condition: Some(Condition::Outside {
            low: 5.0,
            high: 1.0,
        }),
        ..RuleEdit::default()
    };
    assert!(app.monitoring_edit_rule(disk.id.to_string(), bad).is_err());

    // A second open of the same file sees the edit.
    let path = crate::AppPaths::in_dir(&dir).db_path;
    let stored = Db::open(&path).unwrap().get_rule(disk.id.as_str()).unwrap();
    let rule = rules::parse(&stored).unwrap();
    assert_eq!(rule.condition, Condition::Above { value: 80.0 });
    assert_eq!(rule.version, 2);

    let reset = app
        .monitoring_reset_rule(shop, disk.id.to_string())
        .unwrap();
    assert_eq!(reset.rule.condition, disk.condition);
    assert_eq!(reset.rule.version, 3);
    assert_eq!(reset.rule.muted_until_ms, None);
}

#[tokio::test]
async fn a_subject_mute_is_kept_in_its_state_and_only_for_its_own_subject() {
    let app = app_in(&temp_dir());
    let web = host(&app);
    let shop = app.monitoring_add_app("Shop".into()).unwrap().id;
    let added = app
        .monitoring_confirm(shop.clone(), web, vec![unit("nginx")])
        .unwrap();
    let rule = app
        .monitoring_rules(shop)
        .unwrap()
        .into_iter()
        .find(|r| r.default_key.as_deref() == Some("service_down"))
        .unwrap()
        .rule;
    app.monitoring_mute_subject(rule.id.to_string(), added[0].id.clone(), Some(42))
        .unwrap();
    let states = app.state.db.lock().unwrap().rule_states().unwrap();
    let state: RuleState = serde_json::from_str(&states[0].state_json).unwrap();
    assert_eq!(state.muted_until_ms, Some(42));
    assert!(app
        .monitoring_mute_subject(rule.id.to_string(), "comp-other".into(), Some(42))
        .is_err());
}
