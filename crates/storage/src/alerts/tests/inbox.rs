//! The inbox and the settings: folding saves, events capped, acknowledge
//! and mute, unread counts, pruning, and settings that survive a restart.

use crate::{AlertSettingsRow, Db, InboxSave, MAX_INBOX_EVENTS};

fn entry(app: &str, id: Option<String>, open: bool, last_ms: i64) -> InboxSave {
    InboxSave {
        id,
        app_id: app.into(),
        rule_id: "default.service_down.component:c1".into(),
        rule_name: "Service down".into(),
        severity: "critical".into(),
        open,
        first_ms: 1_000,
        last_ms,
        entry_json: "{}".into(),
        target_json: "{}".into(),
        reopened: false,
    }
}

#[test]
fn an_entry_is_folded_in_place_and_reopening_ends_its_acknowledge() {
    let db = Db::open_in_memory().unwrap();
    let app = db.create_app("Shop").unwrap().id;
    let id = db.save_inbox(&entry(&app, None, true, 2_000)).unwrap();
    assert_eq!(db.inbox_unread().unwrap(), vec![(app.clone(), 1)]);
    db.acknowledge_inbox(&id).unwrap();
    db.mute_inbox(&id, Some(9_000)).unwrap();
    assert!(db.inbox_unread().unwrap().is_empty());

    db.save_inbox(&entry(&app, Some(id.clone()), false, 3_000))
        .unwrap();
    let closed = db.get_inbox(&id).unwrap();
    assert!(closed.acknowledged && !closed.open);
    assert_eq!(closed.muted_until_ms, Some(9_000));

    let mut again = entry(&app, Some(id.clone()), true, 4_000);
    again.reopened = true;
    db.save_inbox(&again).unwrap();
    let reopened = db.get_inbox(&id).unwrap();
    assert!(!reopened.acknowledged && !reopened.seen);
    assert_eq!(reopened.muted_until_ms, None);
    assert_eq!(db.list_inbox(Some(&app)).unwrap().len(), 1);
    assert_eq!(
        db.inbox_to_fold(&app, &again.rule_id, 10_000)
            .unwrap()
            .len(),
        1
    );
    db.mark_inbox_seen(&app).unwrap();
    assert!(db.inbox_unread().unwrap().is_empty());
}

#[test]
fn events_are_capped_and_closed_entries_are_pruned() {
    let db = Db::open_in_memory().unwrap();
    let app = db.create_app("Shop").unwrap().id;
    let id = db.save_inbox(&entry(&app, None, false, 5_000)).unwrap();
    for at in 0..(MAX_INBOX_EVENTS as i64 + 20) {
        db.add_inbox_event(&id, at, "{}").unwrap();
    }
    let events = db.inbox_events(&id).unwrap();
    assert_eq!(events.len(), MAX_INBOX_EVENTS);
    assert_eq!(events[0].0, 20);
    let open = db.save_inbox(&entry(&app, None, true, 1_000)).unwrap();
    assert_eq!(db.prune_inbox(6_000).unwrap(), 1);
    assert_eq!(db.list_inbox(None).unwrap()[0].id, open);
    assert!(db.inbox_events(&id).unwrap().is_empty());
    let mut bad = entry(&app, None, true, 1);
    bad.severity = "loud".into();
    assert!(db.save_inbox(&bad).is_err());
    db.delete_app(&app).unwrap();
    assert!(db.list_inbox(None).unwrap().is_empty());
}

#[test]
fn settings_keep_their_floor_and_survive_a_restart() {
    let dir = std::env::temp_dir().join(format!("svk-alerts-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let app = {
        let db = Db::open(&path).unwrap();
        let first = db.alert_settings().unwrap();
        assert_eq!(first.background_secs, 60);
        assert!(!first.keep_in_tray && !first.generic_text);
        let kept = db
            .set_alert_settings(&AlertSettingsRow {
                keep_in_tray: true,
                generic_text: true,
                background_secs: 5,
            })
            .unwrap();
        assert_eq!(kept.background_secs, 30);
        let app = db.create_app("Shop").unwrap().id;
        db.set_app_background(&app, true).unwrap();
        assert!(db.set_app_background("app-missing", true).is_err());
        app
    };
    let db = Db::open(&path).unwrap();
    assert!(db.alert_settings().unwrap().generic_text);
    assert_eq!(db.background_apps().unwrap(), vec![app.clone()]);
    db.set_app_background(&app, false).unwrap();
    assert!(db.background_apps().unwrap().is_empty());
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}
