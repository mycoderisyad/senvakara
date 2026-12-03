//! Host facts (ADR-035, schema v9): what the last probe of a host found (OS,
//! package manager, init, sudo and so on). The facts are opaque JSON here;
//! `crates/workflow` reads and writes them. Only facts are kept, never
//! command output, and the machine id is stored as a hash.

use crate::runs::sha256_hex;
use crate::{Db, Result, StorageError};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

/// Facts are a short list of key/values; anything larger is refused.
pub const MAX_FACTS_JSON_LEN: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostFactsRecord {
    pub host_id: String,
    /// When the host was probed (UTC, ISO 8601).
    pub probed_at: String,
    /// SHA-256 of the machine id, lowercase hex.
    pub machine_id_sha256: Option<String>,
    pub facts: serde_json::Value,
}

const SELECT: &str = "SELECT host_id, probed_at, machine_id_sha256, facts_json FROM host_facts";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<HostFactsRecord> {
    let json: String = r.get(3)?;
    Ok(HostFactsRecord {
        host_id: r.get(0)?,
        probed_at: r.get(1)?,
        machine_id_sha256: r.get(2)?,
        facts: serde_json::from_str(&json).unwrap_or(serde_json::Value::Null),
    })
}

impl Db {
    /// Stores the newest facts of a host (probed now), replacing the last.
    pub fn save_host_facts(
        &self,
        host_id: &str,
        machine_id_sha256: Option<&str>,
        facts: &serde_json::Value,
    ) -> Result<HostFactsRecord> {
        let json = facts.to_string();
        if !facts.is_object() || json.len() > MAX_FACTS_JSON_LEN {
            return Err(StorageError::Invalid(
                "host facts must be a small object".into(),
            ));
        }
        sha256_hex("the machine id hash", machine_id_sha256)?;
        self.conn.execute(
            "INSERT INTO host_facts(host_id, machine_id_sha256, facts_json) VALUES(?1, ?2, ?3) \
             ON CONFLICT(host_id) DO UPDATE SET machine_id_sha256=excluded.machine_id_sha256, \
             facts_json=excluded.facts_json, probed_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')",
            params![host_id, machine_id_sha256, json],
        )?;
        self.host_facts(host_id)?
            .ok_or_else(|| StorageError::NotFound(format!("facts of host {host_id}")))
    }

    pub fn host_facts(&self, host_id: &str) -> Result<Option<HostFactsRecord>> {
        Ok(self
            .conn
            .query_row(&format!("{SELECT} WHERE host_id=?1"), [host_id], row)
            .optional()?)
    }

    /// Every host's last facts.
    pub fn list_host_facts(&self) -> Result<Vec<HostFactsRecord>> {
        let mut st = self.conn.prepare(&format!("{SELECT} ORDER BY host_id"))?;
        let rows = st
            .query_map([], row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Db, HostUpsert, Protocol, SshAuth};
    use serde_json::json;

    fn host(db: &mut Db) -> String {
        db.create_host(&HostUpsert {
            display_name: "VPS".into(),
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

    #[test]
    fn the_newest_facts_replace_the_last_and_go_with_their_host() {
        let mut db = Db::open_in_memory().unwrap();
        let id = host(&mut db);
        assert_eq!(db.host_facts(&id).unwrap(), None);
        let hash = "a".repeat(64);
        db.save_host_facts(&id, Some(&hash), &json!({"pkg": "apt"}))
            .unwrap();
        let saved = db
            .save_host_facts(&id, None, &json!({"pkg": "dnf"}))
            .unwrap();
        assert_eq!(saved.facts, json!({"pkg": "dnf"}));
        assert_eq!(saved.machine_id_sha256, None);
        assert!(!saved.probed_at.is_empty());
        assert_eq!(db.list_host_facts().unwrap(), vec![saved]);
        db.delete_host(&id).unwrap();
        assert!(db.list_host_facts().unwrap().is_empty());
    }

    #[test]
    fn facts_need_a_known_host_a_small_object_and_a_real_hash() {
        let mut db = Db::open_in_memory().unwrap();
        assert!(db
            .save_host_facts("host-missing", None, &json!({}))
            .is_err());
        let id = host(&mut db);
        assert!(db.save_host_facts(&id, None, &json!([1])).is_err());
        let big = "x".repeat(super::MAX_FACTS_JSON_LEN);
        assert!(db
            .save_host_facts(&id, None, &json!({ "big": big }))
            .is_err());
        assert!(db
            .save_host_facts(&id, Some("not-a-hash"), &json!({}))
            .is_err());
        assert_eq!(db.host_facts(&id).unwrap(), None);
    }
}
