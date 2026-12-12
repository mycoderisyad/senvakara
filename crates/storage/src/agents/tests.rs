//! Agent records: no column for the write secret, the cursor and the rule
//! set survive a restart, a deleted host takes its record along, and bad
//! input is refused.

use super::*;
use crate::{HostUpsert, Protocol, SshAuth};

fn host(db: &mut Db, name: &str) -> String {
    db.create_host(&HostUpsert {
        display_name: name.into(),
        os_family: "linux".into(),
        protocol: Protocol::Ssh,
        address: "192.0.2.30".into(),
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

const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn no_column_of_an_agent_record_is_meant_for_the_secret() {
    let db = Db::open_in_memory().unwrap();
    let mut st = db
        .conn
        .prepare("SELECT name FROM pragma_table_info('monitor_agents')")
        .unwrap();
    let columns: Vec<String> = st
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for column in &columns {
        for word in ["secret", "token", "password", "key"] {
            assert!(!column.contains(word), "{column}");
        }
    }
}

#[test]
fn the_cursor_and_the_pushed_rules_survive_a_restart() {
    let dir = std::env::temp_dir().join(format!("svk-agents-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let vps = {
        let mut db = Db::open(&path).unwrap();
        let vps = host(&mut db, "VPS");
        assert_eq!(db.agent_record(&vps).unwrap(), None);
        db.save_agent_seen(&vps, "0.5.0", 1_000).unwrap();
        db.save_agent_cursor(&vps, 42).unwrap();
        db.save_agent_rules(&vps, 3, SHA).unwrap();
        vps
    };
    let db = Db::open(&path).unwrap();
    assert_eq!(
        db.agent_record(&vps).unwrap(),
        Some(AgentRecord {
            host_id: vps.clone(),
            events_cursor: 42,
            rules_version: 3,
            rules_sha256: Some(SHA.into()),
            agent_version: Some("0.5.0".into()),
            seen_ms: Some(1_000),
        })
    );
    assert_eq!(db.list_agent_records().unwrap().len(), 1);
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn deleting_the_host_or_forgetting_the_agent_removes_the_record() {
    let mut db = Db::open_in_memory().unwrap();
    let a = host(&mut db, "a");
    let b = host(&mut db, "b");
    db.save_agent_cursor(&a, 1).unwrap();
    db.save_agent_cursor(&b, 2).unwrap();
    db.delete_host(&a).unwrap();
    assert_eq!(db.agent_record(&a).unwrap(), None);
    db.delete_agent_record(&b).unwrap();
    db.delete_agent_record(&b).unwrap();
    assert!(db.list_agent_records().unwrap().is_empty());
}

#[test]
fn bad_input_is_refused_before_anything_is_written() {
    let mut db = Db::open_in_memory().unwrap();
    let vps = host(&mut db, "VPS");
    assert!(matches!(
        db.save_agent_cursor("no-such-host", 1),
        Err(StorageError::NotFound(_))
    ));
    for bad in ["", "0.5.0 extra", &"9".repeat(40), "0.5\n"] {
        assert!(
            matches!(
                db.save_agent_seen(&vps, bad, 1),
                Err(StorageError::Invalid(_))
            ),
            "{bad:?}"
        );
    }
    for bad in ["", &SHA.to_uppercase(), &SHA[1..]] {
        assert!(matches!(
            db.save_agent_rules(&vps, 1, bad),
            Err(StorageError::Invalid(_))
        ));
    }
    assert!(matches!(
        db.save_agent_cursor(&vps, u64::MAX),
        Err(StorageError::Invalid(_))
    ));
    assert_eq!(db.agent_record(&vps).unwrap(), None);
}
