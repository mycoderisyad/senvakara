//! The service API against a real database: names agree with the model,
//! only confirmed picks are added, a scan marks what an app already has,
//! the plan of the scheduler, the check that never prompts, and the
//! summaries with `None` and a reason.

use std::collections::HashMap;
use std::path::PathBuf;

use senvakara_core::ErrorCode;
use senvakara_monitor_core::model::{ComponentKind, Source};
use senvakara_monitor_core::scan::Locator;
use senvakara_storage::{HostUpsert, Protocol, SshAuth, COMPONENT_KINDS, COMPONENT_SOURCES};

use super::api::{scan_view, summary};
use super::collect::{access, plan};
use super::scheduler::Access;
use super::*;
use crate::wfrun::tests::app_in;

const ROOT: &str = include_str!("../../../monitor-core/tests/fixtures/scan/ubuntu-24.04-root.txt");

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("sv-monitoring-{}", uuid::Uuid::new_v4()))
}

fn host(app: &App, auth: SshAuth, trusted: bool) -> String {
    let mut db = app.state.db.lock().unwrap();
    let id = db
        .create_host(&HostUpsert {
            display_name: "web".into(),
            os_family: "linux".into(),
            protocol: Protocol::Ssh,
            address: "192.0.2.30".into(),
            port: 22,
            username: "deploy".into(),
            auth,
            group_name: None,
            tags: Vec::new(),
            startup_snippet: None,
        })
        .unwrap()
        .id;
    if trusted {
        db.trust_host_key(&id, "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
            .unwrap();
    }
    id
}

fn pick(kind: &str, name: &str, locator: &str) -> ComponentPick {
    ComponentPick {
        kind: kind.into(),
        name: name.into(),
        locator: locator.into(),
    }
}

#[test]
fn stored_kind_and_source_names_are_the_models() {
    let kinds: Vec<&str> = ComponentKind::all().map(|k| k.as_str()).collect();
    assert_eq!(kinds, COMPONENT_KINDS);
    for name in COMPONENT_SOURCES {
        assert_eq!(Source::parse(name).map(|s| s.as_str()), Some(*name));
    }
    assert_eq!(COMPONENT_SOURCES.len(), 4);
}

#[tokio::test]
async fn only_ticked_picks_are_added_and_each_is_checked_again() {
    let app = app_in(&temp_dir());
    let host_id = host(&app, SshAuth::Agent, true);
    let shop = app.monitoring_add_app("Shop".into()).unwrap();
    assert!(app
        .monitoring_components(shop.id.clone())
        .unwrap()
        .is_empty());

    let refused = [
        pick("web_endpoint", "site", "https://example.com"),
        pick("service.systemd", "evil", "a;rm -rf /.service"),
        pick("service.container", "short id", "abc123"),
    ];
    for bad in refused {
        let picks = vec![pick("service.systemd", "nginx", "nginx.service"), bad];
        let err = app
            .monitoring_confirm(shop.id.clone(), host_id.clone(), picks)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
    assert!(
        app.monitoring_components(shop.id.clone())
            .unwrap()
            .is_empty(),
        "nothing half added"
    );

    let picks = vec![
        pick("service.systemd", "nginx", "nginx.service"),
        pick("service.compose", "blog", "blog"),
    ];
    let added = app
        .monitoring_confirm(shop.id.clone(), host_id.clone(), picks.clone())
        .unwrap();
    assert_eq!(added.len(), 2);
    assert!(added.iter().all(|c| c.sources == ["agentless"]));
    let again = app
        .monitoring_confirm(shop.id.clone(), host_id.clone(), picks)
        .unwrap();
    assert_eq!(again[0].id, added[0].id, "not added twice");
    assert_eq!(app.monitoring_components(shop.id.clone()).unwrap().len(), 2);

    app.monitoring_remove_component(added[0].id.clone())
        .unwrap();
    assert_eq!(app.monitoring_components(shop.id.clone()).unwrap().len(), 1);
    app.monitoring_delete_app(shop.id.clone()).unwrap();
    assert!(app.monitoring_apps().unwrap().is_empty());
}

#[tokio::test]
async fn a_scan_marks_what_an_app_already_has_and_stores_nothing() {
    let app = app_in(&temp_dir());
    let host_id = host(&app, SshAuth::Agent, true);
    let shop = app.monitoring_add_app("Shop".into()).unwrap();
    app.monitoring_confirm(
        shop.id.clone(),
        host_id.clone(),
        vec![pick("service.systemd", "nginx", "nginx.service")],
    )
    .unwrap();
    let view = scan_view(&app, host_id.clone(), ROOT).unwrap();
    assert!(view.resource_use_supported);
    assert!(view.root && view.complete);
    let nginx = view
        .proposals
        .iter()
        .find(|p| p.proposal.locator == "nginx.service")
        .unwrap();
    assert_eq!(nginx.already_in.len(), 1);
    assert_eq!(nginx.already_in[0].name, "Shop");
    assert!(view
        .proposals
        .iter()
        .filter(|p| p.proposal.locator != "nginx.service")
        .all(|p| p.already_in.is_empty()));
    assert_eq!(app.monitoring_components(shop.id).unwrap().len(), 1);
}

#[tokio::test]
async fn the_plan_groups_by_host_and_leaves_out_what_no_script_reads() {
    let app = app_in(&temp_dir());
    let one = host(&app, SshAuth::Agent, true);
    let two = host(&app, SshAuth::Agent, true);
    let shop = app.monitoring_add_app("Shop".into()).unwrap();
    let blog = app.monitoring_add_app("Blog".into()).unwrap();
    app.monitoring_confirm(
        shop.id.clone(),
        one.clone(),
        vec![
            pick("service.systemd", "nginx", "nginx.service"),
            pick("web_server_site", "shop", "nginx:shop.example.com"),
        ],
    )
    .unwrap();
    app.monitoring_confirm(
        blog.id.clone(),
        two.clone(),
        vec![pick("service.process", "node", "port:3000")],
    )
    .unwrap();
    // A component without a host is never read over SSH.
    app.state
        .db
        .lock()
        .unwrap()
        .add_components(&[senvakara_storage::ComponentSave {
            app_id: shop.id.clone(),
            name: "site".into(),
            kind: "web_endpoint".into(),
            host_id: None,
            locator: "https://shop.example.com".into(),
            sources: vec!["hub".into()],
        }])
        .unwrap();

    let shop_plan = plan(&app, &WatchScope::App { app_id: shop.id }).unwrap();
    assert_eq!(shop_plan.len(), 1);
    assert_eq!(shop_plan[0].host_id, one);
    let locators: Vec<&Locator> = shop_plan[0].components.iter().map(|(_, l)| l).collect();
    assert_eq!(locators.len(), 2);

    let all = plan(&app, &WatchScope::AllApps).unwrap();
    assert_eq!(all.len(), 2);
    let host_view = plan(
        &app,
        &WatchScope::Host {
            host_id: two.clone(),
        },
    )
    .unwrap();
    assert_eq!(host_view.len(), 1);
    assert_eq!(host_view[0].components[0].1, Locator::Port(3000));

    let bare = host(&app, SshAuth::Agent, true);
    let empty = plan(
        &app,
        &WatchScope::Host {
            host_id: bare.clone(),
        },
    )
    .unwrap();
    assert_eq!(empty.len(), 1, "a host view reads the host's metrics");
    assert!(empty[0].components.is_empty());
}

#[tokio::test]
async fn a_host_that_would_need_the_user_is_never_read() {
    let app = app_in(&temp_dir());
    let untrusted = host(&app, SshAuth::Agent, false);
    let no_password = host(&app, SshAuth::Password, true);
    let ready = host(&app, SshAuth::Agent, true);
    let key_dir = temp_dir();
    std::fs::create_dir_all(&key_dir).unwrap();
    let key = key_dir.join("id_test");
    std::fs::write(
        &key,
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n",
    )
    .unwrap();
    let locked_key = host(
        &app,
        SshAuth::KeyFile {
            path: key.to_string_lossy().into_owned(),
        },
        true,
    );
    for id in [&untrusted, &no_password, &locked_key] {
        assert!(matches!(access(&app, id), Access::NeedsUser(_)), "{id}");
    }
    assert_eq!(access(&app, &ready), Access::Ready);
    assert!(matches!(access(&app, "no-such-host"), Access::NeedsUser(_)));
    let _ = std::fs::remove_dir_all(key_dir);
}

#[tokio::test]
async fn a_watch_needs_an_app_or_host_that_exists() {
    let app = app_in(&temp_dir());
    let sink: crate::Sink<LiveEvent> = std::sync::Arc::new(|_| true);
    let err = app
        .monitoring_watch(
            WatchScope::App {
                app_id: "nope".into(),
            },
            sink.clone(),
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let id = app.monitoring_watch(WatchScope::AllApps, sink).unwrap();
    app.monitoring_unwatch(id).unwrap();
}

#[tokio::test]
async fn the_overview_has_no_values_while_the_section_is_closed() {
    let app = app_in(&temp_dir());
    let host_id = host(&app, SshAuth::Agent, true);
    let shop = app.monitoring_add_app("Shop".into()).unwrap();
    app.monitoring_confirm(
        shop.id,
        host_id,
        vec![pick("service.systemd", "nginx", "nginx.service")],
    )
    .unwrap();
    let rows = app.monitoring_overview().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].cpu_percent, None);
    assert_eq!(rows[0].memory_bytes, None);
    assert!(rows[0]
        .reason
        .as_deref()
        .unwrap()
        .contains("only while Monitoring is open"));
    let hosts = app.monitoring_hosts().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].components, 1);
    assert_eq!(hosts[0].apps[0].name, "Shop");
    assert_eq!(hosts[0].metrics, None);
}

fn value(id: &str, state: UseState, cpu: Option<f64>, memory: Option<u64>) -> ComponentUse {
    ComponentUse {
        component_id: id.into(),
        host_id: "h".into(),
        state,
        reason: Some(format!("{id} reason")),
        cpu_percent: cpu,
        memory_bytes: memory,
        memory_limit: None,
        pids: None,
        read_bytes_per_sec: None,
        write_bytes_per_sec: None,
        approximate: id == "bare",
    }
}

fn record(id: &str) -> ComponentRecord {
    ComponentRecord {
        id: id.into(),
        app_id: "a".into(),
        name: id.into(),
        kind: "service.systemd".into(),
        host_id: Some("h".into()),
        locator: "x.service".into(),
        sources: vec!["agentless".into()],
        confirmed: true,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

fn app_record() -> AppRecord {
    AppRecord {
        id: "a".into(),
        name: "Shop".into(),
        component_count: 3,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

#[test]
fn an_app_sums_what_was_measured_and_says_what_was_not() {
    let records = [record("unit"), record("bare"), record("gone")];
    let refs: Vec<&ComponentRecord> = records.iter().collect();
    let uses: HashMap<String, ComponentUse> = [
        value("unit", UseState::Measured, Some(1.5), Some(100)),
        value("bare", UseState::Measured, Some(0.5), Some(50)),
        value("gone", UseState::Gone, None, None),
    ]
    .into_iter()
    .map(|u| (u.component_id.clone(), u))
    .collect();
    let row = summary(app_record(), &refs, &uses, true);
    assert_eq!(row.cpu_percent, Some(2.0));
    assert_eq!(row.memory_bytes, Some(150));
    assert_eq!(row.measured, 2);
    assert!(row.approximate);
    assert_eq!(row.reason.as_deref(), Some("2 of 3 components measured"));

    let none: HashMap<String, ComponentUse> = [value("unit", UseState::NotSupported, None, None)]
        .into_iter()
        .map(|u| (u.component_id.clone(), u))
        .collect();
    let row = summary(app_record(), &refs[..1], &none, true);
    assert_eq!((row.cpu_percent, row.memory_bytes), (None, None));
    assert_eq!(row.reason.as_deref(), Some("unit reason"));
}
