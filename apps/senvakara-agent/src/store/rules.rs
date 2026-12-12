//! The rule set the desktop pushed and the rule states (MON-IMPL-37,
//! migration 0002). Both are JSON the store does not read: the rule set is
//! a list of `protocol::HostRule`, a state a `rules::RuleState`.

use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use super::{Result, Store};

/// Most events kept; older ones are pruned first (180 days is the other
/// cap). At a few hundred bytes each, about 3 MB.
pub const MAX_EVENTS: i64 = 10_000;

/// What the store holds for the rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredRules {
    /// The rule set's version and JSON, `None` before the first push.
    pub set: Option<(u64, String)>,
    /// `(rule, subject, state JSON)`.
    pub states: Vec<(String, String, String)>,
}

impl Store {
    pub fn load_rules(&self) -> Result<StoredRules> {
        let set = self
            .conn
            .query_row("SELECT version, body FROM rule_set WHERE id = 1", [], |r| {
                Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get(1)?))
            })
            .optional()?;
        let mut stmt = self
            .conn
            .prepare("SELECT rule, subject, state FROM rule_states ORDER BY rule, subject")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(StoredRules {
            set,
            states: rows.collect::<rusqlite::Result<_>>()?,
        })
    }

    /// Replaces the rule set and deletes the states `drop` names as
    /// `(rule, subject)`, in one transaction.
    pub fn save_rule_set(
        &mut self,
        version: u64,
        body: &str,
        drop: &[(String, String)],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO rule_set (id, version, body) VALUES (1, ?1, ?2) \
             ON CONFLICT (id) DO UPDATE SET version = ?1, body = ?2",
            params![i64::try_from(version).unwrap_or(i64::MAX), body],
        )?;
        {
            let mut delete =
                tx.prepare_cached("DELETE FROM rule_states WHERE rule = ?1 AND subject = ?2")?;
            for (rule, subject) in drop {
                delete.execute(params![rule, subject])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Writes rule states and appends events in one transaction, so a
    /// transition is recorded exactly when the state that follows it is.
    /// Returns the sequence number of the last event, if any.
    pub fn commit_rules(
        &mut self,
        states: &[(String, String, String)],
        events: &[(i64, String, Value)],
    ) -> Result<Option<u64>> {
        let tx = self.conn.transaction()?;
        {
            let mut upsert = tx.prepare_cached(
                "INSERT INTO rule_states (rule, subject, state) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (rule, subject) DO UPDATE SET state = ?3",
            )?;
            for (rule, subject, state) in states {
                upsert.execute(params![rule, subject, state])?;
            }
        }
        let mut last = None;
        {
            let mut insert =
                tx.prepare_cached("INSERT INTO events (ts, kind, body) VALUES (?1, ?2, ?3)")?;
            for (ts, kind, body) in events {
                insert.execute(params![ts, kind, body.to_string()])?;
                last = Some(tx.last_insert_rowid() as u64);
            }
        }
        tx.commit()?;
        Ok(last)
    }
}
