//! Connections: no column for a token, links that go with their component
//! or connection but never take the other with them, and bad input.

use super::*;
use crate::ComponentSave;

fn save(provider: &str, name: &str) -> ConnectionSave {
    ConnectionSave {
        id: new_connection_id(),
        provider: provider.into(),
        name: name.into(),
        scope: Some("team_abc123".into()),
        outcome: "ok".into(),
        note: None,
    }
}

fn provider_component(db: &mut Db, app: &str, locator: &str) -> String {
    db.add_components(&[ComponentSave {
        app_id: app.into(),
        name: locator.into(),
        kind: "provider_deployment".into(),
        host_id: None,
        locator: locator.into(),
        sources: vec!["provider".into()],
    }])
    .unwrap()
    .remove(0)
    .id
}

#[test]
fn no_column_of_a_connection_is_meant_for_a_token() {
    let db = Db::open_in_memory().unwrap();
    let mut st = db
        .conn
        .prepare("SELECT name FROM pragma_table_info('monitor_connections')")
        .unwrap();
    let columns: Vec<String> = st
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        columns,
        [
            "id",
            "provider",
            "name",
            "scope",
            "created_at",
            "checked_at",
            "outcome",
            "note"
        ]
    );
    for column in &columns {
        for word in ["token", "secret", "hash", "key", "password"] {
            assert!(!column.contains(word), "{column}");
        }
    }
}

#[test]
fn a_connection_survives_a_restart_and_keeps_its_last_outcome() {
    let dir = std::env::temp_dir().join(format!("svk-conn-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let id = {
        let db = Db::open(&path).unwrap();
        let added = db.add_connection(&save("vercel", "  Work team ")).unwrap();
        assert_eq!(added.name, "Work team");
        assert!(added.checked_at.is_some());
        db.set_connection_outcome(&added.id, "connect_again", Some("revoked"))
            .unwrap();
        added.id
    };
    let db = Db::open(&path).unwrap();
    let back = db.get_connection(&id).unwrap();
    assert_eq!(back.outcome.as_deref(), Some("connect_again"));
    assert_eq!(back.note.as_deref(), Some("revoked"));
    assert_eq!(db.list_connections().unwrap(), vec![back]);
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn removing_a_connection_unlinks_its_components_but_keeps_them() {
    let mut db = Db::open_in_memory().unwrap();
    let app = db.create_app("Shop").unwrap();
    let component = provider_component(&mut db, &app.id, "vercel:prj_1");
    let connection = db.add_connection(&save("vercel", "Team")).unwrap();
    db.link_component(&component, &connection.id).unwrap();
    assert_eq!(
        db.component_connection(&component).unwrap().as_deref(),
        Some(connection.id.as_str())
    );
    assert_eq!(
        db.connection_components(&connection.id).unwrap(),
        vec![component.clone()]
    );
    db.delete_connection(&connection.id).unwrap();
    assert_eq!(db.component_connection(&component).unwrap(), None);
    assert_eq!(db.get_component(&component).unwrap().id, component);
}

#[test]
fn deleting_an_app_removes_the_links_of_its_components_but_not_the_connection() {
    let mut db = Db::open_in_memory().unwrap();
    let app = db.create_app("Shop").unwrap();
    let component = provider_component(&mut db, &app.id, "vercel:prj_1");
    let connection = db.add_connection(&save("vercel", "Team")).unwrap();
    db.link_component(&component, &connection.id).unwrap();
    db.delete_app(&app.id).unwrap();
    assert!(db.connection_components(&connection.id).unwrap().is_empty());
    assert_eq!(db.list_connections().unwrap().len(), 1);
}

#[test]
fn bad_connections_and_outcomes_are_refused() {
    let db = Db::open_in_memory().unwrap();
    let bad = [
        ConnectionSave {
            provider: "github".into(),
            ..save("vercel", "x")
        },
        ConnectionSave {
            id: "secret-1".into(),
            ..save("vercel", "x")
        },
        save("vercel", " "),
        ConnectionSave {
            scope: Some("team a/b".into()),
            ..save("vercel", "x")
        },
        ConnectionSave {
            outcome: "fine".into(),
            ..save("vercel", "x")
        },
        ConnectionSave {
            note: Some("line\nbreak".into()),
            ..save("vercel", "x")
        },
    ];
    for item in bad {
        assert!(
            matches!(db.add_connection(&item), Err(StorageError::Invalid(_))),
            "{item:?}"
        );
    }
    assert!(db.list_connections().unwrap().is_empty());
    let added = db.add_connection(&save("supabase", "Personal")).unwrap();
    assert!(db.set_connection_outcome(&added.id, "great", None).is_err());
    assert!(matches!(
        db.set_connection_outcome("conn-missing", "ok", None),
        Err(StorageError::NotFound(_))
    ));
    assert!(matches!(
        db.link_component("comp-missing", &added.id),
        Err(StorageError::NotFound(_))
    ));
}
