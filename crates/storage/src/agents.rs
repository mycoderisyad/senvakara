//! The desktop's record of each host's monitoring agent (MON-IMPL-40,
//! schema v15): the cursor of `events.since`, the rule set last pushed and
//! the version that last answered. No column holds the per-host write
//! secret or its hash: `crates/app` keeps the secret in the OS credential
//! store.

use crate::{Db, Result, StorageError};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

/// Longest agent version kept (`0.5.0`, a pre-release suffix at most).
pub const MAX_AGENT_VERSION_LEN: usize = 32;

/// One host's agent as the desktop last saw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentRecord {
    pub host_id: String,
    /// The `next_cursor` of the last `events.since` page read.
    pub events_cursor: u64,
    /// 0 before the first `rules.put`.
    pub rules_version: u64,
    /// SHA-256 (hex) of the rule set last pushed.
    pub rules_sha256: Option<String>,
    pub agent_version: Option<String>,
    pub seen_ms: Option<i64>,
}

const SELECT: &str = "SELECT host_id, events_cursor, rules_version, rules_sha256, \
     agent_version, seen_ms FROM monitor_agents";

fn map_row(r: &Row<'_>) -> rusqlite::Result<AgentRecord> {
    Ok(AgentRecord {
        host_id: r.get(0)?,
        events_cursor: r.get::<_, i64>(1)?.max(0) as u64,
        rules_version: r.get::<_, i64>(2)?.max(0) as u64,
        rules_sha256: r.get(3)?,
        agent_version: r.get(4)?,
        seen_ms: r.get(5)?,
    })
}

/// A cursor or version as SQLite stores it; refused above `i64::MAX`.
fn stored(value: u64, what: &str) -> Result<i64> {
    i64::try_from(value).map_err(|_| StorageError::Invalid(format!("{what} {value} is too large")))
}

fn is_hex_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Db {
    /// The record of `host_id`, `None` before its agent first answered.
    pub fn agent_record(&self, host_id: &str) -> Result<Option<AgentRecord>> {
        Ok(self
            .conn
            .query_row(&format!("{SELECT} WHERE host_id=?1"), [host_id], map_row)
            .optional()?)
    }

    /// Every host whose agent answered once, by host id.
    pub fn list_agent_records(&self) -> Result<Vec<AgentRecord>> {
        let mut st = self.conn.prepare(&format!("{SELECT} ORDER BY host_id"))?;
        let rows = st.query_map([], map_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Makes sure `host_id` has a row; fails for an unknown host.
    fn ensure_agent_row(&self, host_id: &str) -> Result<()> {
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO monitor_agents(host_id) \
             SELECT id FROM hosts WHERE id=?1",
            [host_id],
        )?;
        if n == 0 && self.agent_record(host_id)?.is_none() {
            return Err(StorageError::NotFound(format!("host {host_id}")));
        }
        Ok(())
    }

    /// Records that `version` of the agent answered at `seen_ms`.
    pub fn save_agent_seen(&self, host_id: &str, version: &str, seen_ms: i64) -> Result<()> {
        if version.is_empty()
            || version.len() > MAX_AGENT_VERSION_LEN
            || version.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(StorageError::Invalid(format!(
                "agent version {version:?} is not a version"
            )));
        }
        self.ensure_agent_row(host_id)?;
        self.conn.execute(
            "UPDATE monitor_agents SET agent_version=?2, seen_ms=?3 WHERE host_id=?1",
            params![host_id, version, seen_ms],
        )?;
        Ok(())
    }

    /// Keeps `cursor` as the place the next `events.since` starts from.
    pub fn save_agent_cursor(&self, host_id: &str, cursor: u64) -> Result<()> {
        let cursor = stored(cursor, "cursor")?;
        self.ensure_agent_row(host_id)?;
        self.conn.execute(
            "UPDATE monitor_agents SET events_cursor=?2 WHERE host_id=?1",
            params![host_id, cursor],
        )?;
        Ok(())
    }

    /// Records the rule set pushed to the host's agent.
    pub fn save_agent_rules(&self, host_id: &str, version: u64, sha256: &str) -> Result<()> {
        if !is_hex_sha256(sha256) {
            return Err(StorageError::Invalid(
                "the rule set hash is not 64 lowercase hex characters".into(),
            ));
        }
        let version = stored(version, "rule set version")?;
        self.ensure_agent_row(host_id)?;
        self.conn.execute(
            "UPDATE monitor_agents SET rules_version=?2, rules_sha256=?3 WHERE host_id=?1",
            params![host_id, version, sha256],
        )?;
        Ok(())
    }

    /// Forgets the host's agent (after a remove). Forgetting a host that
    /// has no record is fine.
    pub fn delete_agent_record(&self, host_id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM monitor_agents WHERE host_id=?1", [host_id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
