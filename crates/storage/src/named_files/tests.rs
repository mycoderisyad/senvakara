//! Named files: kept per component and kind, once each, capped, gone with
//! their component, and bad input refused.

use super::*;
use crate::{ComponentSave, HostUpsert, Protocol, SshAuth};

fn component(db: &mut Db) -> String {
    let host = db
        .create_host(&HostUpsert {
            display_name: "VPS".into(),
            os_family: "linux".into(),
            protocol: Protocol::Ssh,
            address: "192.0.2.40".into(),
            port: 22,
            username: "deploy".into(),
            auth: SshAuth::Agent,
            group_name: None,
            tags: Vec::new(),
            startup_snippet: None,
        })
        .unwrap()
        .id;
    let app = db.create_app("Shop").unwrap();
    db.add_components(&[ComponentSave {
        app_id: app.id,
        name: "worker".into(),
        kind: "service.process".into(),
        host_id: Some(host),
        locator: "comm:worker".into(),
        sources: vec!["agentless".into()],
    }])
    .unwrap()
    .remove(0)
    .id
}

#[test]
fn named_files_are_kept_per_kind_once_each() {
    let mut db = Db::open_in_memory().unwrap();
    let id = component(&mut db);
    db.add_named_file(&id, "log", "/var/log/worker.log")
        .unwrap();
    db.add_named_file(&id, "access", "/var/log/nginx/shop.log")
        .unwrap();
    let again = db
        .add_named_file(&id, "log", "/var/log/worker.log")
        .unwrap();
    assert_eq!(again.path, "/var/log/worker.log");
    db.add_named_file(&id, "access", "/var/log/worker.log")
        .unwrap();
    let files = db.list_named_files(Some(&id)).unwrap();
    let kinds: Vec<(&str, &str)> = files
        .iter()
        .map(|f| (f.kind.as_str(), f.path.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("access", "/var/log/nginx/shop.log"),
            ("access", "/var/log/worker.log"),
            ("log", "/var/log/worker.log"),
        ]
    );
    assert_eq!(db.list_named_files(None).unwrap().len(), 3);
    db.remove_named_file(&id, "access", "/var/log/worker.log")
        .unwrap();
    assert!(matches!(
        db.remove_named_file(&id, "access", "/var/log/worker.log"),
        Err(StorageError::NotFound(_))
    ));
    assert_eq!(db.list_named_files(Some(&id)).unwrap().len(), 2);
}

#[test]
fn a_component_takes_its_named_files_along() {
    let mut db = Db::open_in_memory().unwrap();
    let id = component(&mut db);
    db.add_named_file(&id, "log", "/srv/app.log").unwrap();
    db.delete_component(&id).unwrap();
    assert!(db.list_named_files(None).unwrap().is_empty());
}

#[test]
fn bad_files_and_too_many_are_refused() {
    let mut db = Db::open_in_memory().unwrap();
    let id = component(&mut db);
    for (kind, path) in [
        ("error", "/var/log/a.log"),
        ("log", "relative.log"),
        ("log", ""),
        ("log", "/var/log/a\n.log"),
    ] {
        assert!(
            matches!(
                db.add_named_file(&id, kind, path),
                Err(StorageError::Invalid(_))
            ),
            "{kind} {path:?}"
        );
    }
    let long = format!("/{}", "a".repeat(MAX_NAMED_PATH_LEN));
    assert!(db.add_named_file(&id, "log", &long).is_err());
    assert!(matches!(
        db.add_named_file("no-such-component", "log", "/var/log/a.log"),
        Err(StorageError::NotFound(_))
    ));
    for n in 0..MAX_NAMED_FILES {
        db.add_named_file(&id, "log", &format!("/var/log/{n}.log"))
            .unwrap();
    }
    assert!(matches!(
        db.add_named_file(&id, "log", "/var/log/one-more.log"),
        Err(StorageError::Invalid(_))
    ));
}
