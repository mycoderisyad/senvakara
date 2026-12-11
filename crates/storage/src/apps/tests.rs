//! Apps and components: the pass line of MON-IMPL-11 (they survive a
//! restart; deleting an app removes its components and nothing else; no
//! secret in any column) and the adverse paths.

use super::*;
use crate::{HostUpsert, Protocol, SshAuth};

fn host(db: &mut Db, name: &str) -> String {
    db.create_host(&HostUpsert {
        display_name: name.into(),
        os_family: "linux".into(),
        protocol: Protocol::Ssh,
        address: "192.0.2.20".into(),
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

fn unit(app: &str, host: &str, locator: &str) -> ComponentSave {
    ComponentSave {
        app_id: app.into(),
        name: locator.trim_end_matches(".service").into(),
        kind: "service.systemd".into(),
        host_id: Some(host.into()),
        locator: locator.into(),
        sources: vec!["agentless".into()],
    }
}

fn count(db: &Db, table: &str) -> i64 {
    db.conn
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn apps_and_components_survive_a_restart() {
    let dir = std::env::temp_dir().join(format!("svk-apps-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let (app, components) = {
        let mut db = Db::open(&path).unwrap();
        let vps = host(&mut db, "VPS");
        let app = db.create_app("  Shop ").unwrap();
        let components = db
            .add_components(&[
                unit(&app.id, &vps, "nginx.service"),
                ComponentSave {
                    kind: "service.container".into(),
                    name: "shop-web-1".into(),
                    locator: "91b3571aeb12d0d098c3e1c10db0f10828591115d6d035043154715a91b69a21"
                        .into(),
                    sources: vec!["agentless".into(), "agent".into(), "agentless".into()],
                    ..unit(&app.id, &vps, "x")
                },
            ])
            .unwrap();
        (db.get_app(&app.id).unwrap(), components)
    };
    let db = Db::open(&path).unwrap();
    assert_eq!(db.list_apps().unwrap(), vec![app.clone()]);
    assert_eq!(app.name, "Shop");
    assert_eq!(app.component_count, 2);
    let mut stored = db.list_components(&app.id).unwrap();
    stored.sort_by(|a, b| a.locator.cmp(&b.locator));
    let mut expected = components;
    expected.sort_by(|a, b| a.locator.cmp(&b.locator));
    assert_eq!(stored, expected);
    assert_eq!(stored[0].sources, ["agent", "agentless"]);
    assert!(stored.iter().all(|c| c.confirmed));
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn deleting_an_app_removes_its_components_and_nothing_else() {
    let mut db = Db::open_in_memory().unwrap();
    let vps = host(&mut db, "VPS");
    let shop = db.create_app("Shop").unwrap();
    let blog = db.create_app("Blog").unwrap();
    db.add_components(&[
        unit(&shop.id, &vps, "nginx.service"),
        unit(&shop.id, &vps, "shop.service"),
    ])
    .unwrap();
    let kept = db
        .add_components(&[unit(&blog.id, &vps, "nginx.service")])
        .unwrap();
    let hosts_before = db.list_hosts().unwrap();
    assert_eq!(count(&db, "monitor_component_sources"), 3);

    db.delete_app(&shop.id).unwrap();

    assert_eq!(db.list_apps().unwrap(), vec![db.get_app(&blog.id).unwrap()]);
    assert_eq!(db.list_components(&blog.id).unwrap(), kept);
    assert_eq!(db.list_host_components().unwrap(), kept);
    assert_eq!(count(&db, "monitor_components"), 1);
    assert_eq!(
        count(&db, "monitor_component_sources"),
        1,
        "sources cascade"
    );
    assert_eq!(db.list_hosts().unwrap(), hosts_before);
    assert!(matches!(
        db.list_components(&shop.id),
        Err(StorageError::NotFound(_))
    ));
    assert!(matches!(
        db.delete_app(&shop.id),
        Err(StorageError::NotFound(_))
    ));
}

#[test]
fn deleting_a_host_removes_its_components_but_keeps_the_app() {
    let mut db = Db::open_in_memory().unwrap();
    let vps = host(&mut db, "VPS");
    let other = host(&mut db, "Other");
    let shop = db.create_app("Shop").unwrap();
    let endpoint = ComponentSave {
        kind: "web_endpoint".into(),
        name: "Health".into(),
        host_id: None,
        locator: "https://shop.example.com/health".into(),
        ..unit(&shop.id, &vps, "x")
    };
    let added = db
        .add_components(&[
            unit(&shop.id, &vps, "nginx.service"),
            unit(&shop.id, &other, "nginx.service"),
            endpoint,
        ])
        .unwrap();
    db.delete_host(&vps).unwrap();
    let left = db.list_components(&shop.id).unwrap();
    assert_eq!(left.len(), 2);
    assert!(left
        .iter()
        .all(|c| c.host_id.as_deref() != Some(vps.as_str())));
    assert!(left.contains(&added[1]) && left.contains(&added[2]));
    assert_eq!(db.get_app(&shop.id).unwrap().component_count, 2);
}

#[test]
fn no_column_is_meant_for_a_secret() {
    let db = Db::open_in_memory().unwrap();
    let mut columns = Vec::new();
    for table in [
        "monitor_apps",
        "monitor_components",
        "monitor_component_sources",
    ] {
        let mut st = db
            .conn
            .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .unwrap();
        let names = st
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        columns.extend(names.into_iter().map(|name| format!("{table}.{name}")));
    }
    assert_eq!(
        columns,
        [
            "monitor_apps.id",
            "monitor_apps.name",
            "monitor_apps.created_at",
            "monitor_apps.updated_at",
            "monitor_components.id",
            "monitor_components.app_id",
            "monitor_components.name",
            "monitor_components.kind",
            "monitor_components.host_id",
            "monitor_components.locator",
            "monitor_components.confirmed",
            "monitor_components.created_at",
            "monitor_components.updated_at",
            "monitor_component_sources.component_id",
            "monitor_component_sources.source",
        ]
    );
    for column in &columns {
        for word in ["password", "secret", "token", "key", "env", "command"] {
            assert!(!column.contains(word), "{column}");
        }
    }
}

#[test]
fn a_component_already_in_the_app_is_not_added_twice() {
    let mut db = Db::open_in_memory().unwrap();
    let vps = host(&mut db, "VPS");
    let shop = db.create_app("Shop").unwrap();
    let first = db
        .add_components(&[unit(&shop.id, &vps, "nginx.service")])
        .unwrap();
    let again = db
        .add_components(&[unit(&shop.id, &vps, "nginx.service")])
        .unwrap();
    assert_eq!(first, again);
    assert_eq!(db.list_components(&shop.id).unwrap().len(), 1);
    // The same thing in another app is a component of that app too.
    let blog = db.create_app("Blog").unwrap();
    db.add_components(&[unit(&blog.id, &vps, "nginx.service")])
        .unwrap();
    assert_eq!(db.list_host_components().unwrap().len(), 2);
}

#[test]
fn bad_input_is_refused_and_nothing_is_half_added() {
    let mut db = Db::open_in_memory().unwrap();
    let vps = host(&mut db, "VPS");
    let shop = db.create_app("Shop").unwrap();
    assert!(db.create_app(" ").is_err());
    assert!(db.create_app(&"x".repeat(MAX_APP_NAME_LEN + 1)).is_err());
    assert!(db.rename_app("app-missing", "New").is_err());
    let bad = [
        ComponentSave {
            kind: "mainframe".into(),
            ..unit(&shop.id, &vps, "a.service")
        },
        ComponentSave {
            sources: vec!["cloud".into()],
            ..unit(&shop.id, &vps, "a.service")
        },
        ComponentSave {
            sources: Vec::new(),
            ..unit(&shop.id, &vps, "a.service")
        },
        ComponentSave {
            locator: "a.service\nrm -rf /".into(),
            ..unit(&shop.id, &vps, "x")
        },
        ComponentSave {
            locator: String::new(),
            ..unit(&shop.id, &vps, "x")
        },
        ComponentSave {
            name: " ".into(),
            ..unit(&shop.id, &vps, "a.service")
        },
        unit("app-missing", &vps, "a.service"),
        unit(&shop.id, "host-missing", "a.service"),
    ];
    for item in bad {
        let batch = [unit(&shop.id, &vps, "good.service"), item.clone()];
        assert!(db.add_components(&batch).is_err(), "{item:?}");
    }
    assert!(db.list_components(&shop.id).unwrap().is_empty());
    assert!(db.delete_component("comp-missing").is_err());
}

#[test]
fn renaming_keeps_the_id_and_removing_a_component_keeps_the_rest() {
    let mut db = Db::open_in_memory().unwrap();
    let vps = host(&mut db, "VPS");
    let shop = db.create_app("Shop").unwrap();
    let renamed = db.rename_app(&shop.id, "Shop v2").unwrap();
    assert_eq!(
        (renamed.id.as_str(), renamed.name.as_str()),
        (shop.id.as_str(), "Shop v2")
    );
    let added = db
        .add_components(&[
            unit(&shop.id, &vps, "nginx.service"),
            unit(&shop.id, &vps, "shop.service"),
        ])
        .unwrap();
    db.delete_component(&added[0].id).unwrap();
    assert_eq!(
        db.list_components(&shop.id).unwrap(),
        vec![added[1].clone()]
    );
    assert_eq!(count(&db, "monitor_component_sources"), 1);
}
