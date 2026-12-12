//! Rules, the seeds that give each subject its default rules exactly once,
//! and the state of each rule per subject (schema v13).

use crate::{Db, Result, StorageError};
use rusqlite::{params, OptionalExtension, Row};

/// The largest rule or state JSON kept.
pub const MAX_RULE_JSON_LEN: usize = 64 * 1024;
const MAX_ID_LEN: usize = 300;

/// A stored rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRow {
    pub id: String,
    pub app_id: String,
    pub component_id: Option<String>,
    pub host_id: Option<String>,
    /// `default` or `user`.
    pub origin: String,
    pub default_key: Option<String>,
    pub version: u32,
    pub muted_until_ms: Option<i64>,
    pub rule_json: String,
    pub created_at: String,
    pub updated_at: String,
}

/// What a rule stores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSave {
    pub id: String,
    pub app_id: String,
    pub component_id: Option<String>,
    pub host_id: Option<String>,
    pub default_key: Option<String>,
    pub version: u32,
    pub muted_until_ms: Option<i64>,
    pub rule_json: String,
}

/// A default rule given to one subject, or removed from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSeed {
    pub app_id: String,
    /// The component id, or the host id of a host rule.
    pub subject: String,
    pub default_key: String,
    pub rule_id: String,
    pub removed: bool,
}

/// Where one rule stands for one subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleStateRow {
    pub rule_id: String,
    pub subject: String,
    pub state_json: String,
}

const SELECT: &str = "SELECT id, app_id, component_id, host_id, origin, default_key, version, \
     muted_until_ms, rule_json, created_at, updated_at FROM monitor_rules";

fn map_row(r: &Row<'_>) -> rusqlite::Result<RuleRow> {
    Ok(RuleRow {
        id: r.get(0)?,
        app_id: r.get(1)?,
        component_id: r.get(2)?,
        host_id: r.get(3)?,
        origin: r.get(4)?,
        default_key: r.get(5)?,
        version: r.get(6)?,
        muted_until_ms: r.get(7)?,
        rule_json: r.get(8)?,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

fn invalid(message: impl Into<String>) -> StorageError {
    StorageError::Invalid(message.into())
}

fn checked_id(id: &str, what: &str) -> Result<()> {
    if id.is_empty() || id.len() > MAX_ID_LEN || id.chars().any(char::is_control) {
        return Err(invalid(format!(
            "a {what} id needs 1 to {MAX_ID_LEN} bytes"
        )));
    }
    Ok(())
}

fn checked_json(json: &str) -> Result<()> {
    if json.is_empty() || json.len() > MAX_RULE_JSON_LEN {
        return Err(invalid(format!(
            "rule JSON needs 1 to {MAX_RULE_JSON_LEN} bytes"
        )));
    }
    Ok(())
}

fn checked(save: &RuleSave) -> Result<()> {
    checked_id(&save.id, "rule")?;
    checked_json(&save.rule_json)?;
    if save.component_id.is_some() && save.host_id.is_some() {
        return Err(invalid("a rule covers a component or a host, not both"));
    }
    Ok(())
}

const INSERT: &str = "INSERT INTO monitor_rules(id, app_id, component_id, host_id, origin, \
     default_key, version, muted_until_ms, rule_json) \
     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";

fn origin(save: &RuleSave) -> &'static str {
    if save.default_key.is_some() {
        "default"
    } else {
        "user"
    }
}

impl Db {
    /// The rules of `app_id`, or of every app, oldest first.
    pub fn list_rules(&self, app_id: Option<&str>) -> Result<Vec<RuleRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "{SELECT} WHERE ?1 IS NULL OR app_id=?1 ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map([app_id], map_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_rule(&self, id: &str) -> Result<RuleRow> {
        self.conn
            .query_row(&format!("{SELECT} WHERE id=?1"), [id], map_row)
            .optional()?
            .ok_or_else(|| StorageError::NotFound(format!("rule {id}")))
    }

    /// Adds a user rule.
    pub fn add_rule(&self, save: &RuleSave) -> Result<RuleRow> {
        checked(save)?;
        self.conn.execute(
            INSERT,
            params![
                save.id,
                save.app_id,
                save.component_id,
                save.host_id,
                origin(save),
                save.default_key,
                save.version,
                save.muted_until_ms,
                save.rule_json
            ],
        )?;
        self.get_rule(&save.id)
    }

    /// Gives `subject` of `app_id` each of `defaults` it never had, in one
    /// transaction; a default it had (kept or removed) is skipped. Returns
    /// the rules added.
    pub fn seed_rules(&mut self, subject: &str, defaults: &[RuleSave]) -> Result<Vec<RuleRow>> {
        for save in defaults {
            checked(save)?;
            if save.default_key.is_none() {
                return Err(invalid("only a default rule is seeded"));
            }
        }
        let tx = self.conn.transaction()?;
        let mut added = Vec::new();
        for save in defaults {
            let new = tx.execute(
                "INSERT OR IGNORE INTO monitor_rule_seeds(app_id, subject, default_key, rule_id, \
                 component_id, host_id) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    save.app_id,
                    subject,
                    save.default_key,
                    save.id,
                    save.component_id,
                    save.host_id
                ],
            )?;
            if new == 0 {
                continue;
            }
            tx.execute(
                INSERT,
                params![
                    save.id,
                    save.app_id,
                    save.component_id,
                    save.host_id,
                    "default",
                    save.default_key,
                    save.version,
                    save.muted_until_ms,
                    save.rule_json
                ],
            )?;
            added.push(save.id.clone());
        }
        tx.commit()?;
        added.iter().map(|id| self.get_rule(id)).collect()
    }

    /// Replaces the definition and the mute of a rule.
    pub fn update_rule(&self, save: &RuleSave) -> Result<RuleRow> {
        checked(save)?;
        let n = self.conn.execute(
            "UPDATE monitor_rules SET version=?2, muted_until_ms=?3, rule_json=?4, \
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",
            params![save.id, save.version, save.muted_until_ms, save.rule_json],
        )?;
        if n == 0 {
            return Err(StorageError::NotFound(format!("rule {}", save.id)));
        }
        self.get_rule(&save.id)
    }

    /// Deletes a rule and its states. A default rule's seed is kept as
    /// removed, so the default does not come back by itself.
    pub fn delete_rule(&mut self, id: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        let n = tx.execute("DELETE FROM monitor_rules WHERE id=?1", [id])?;
        if n == 0 {
            return Err(StorageError::NotFound(format!("rule {id}")));
        }
        tx.execute(
            "UPDATE monitor_rule_seeds SET removed=1 WHERE rule_id=?1",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Puts a default rule back as `save` describes it (reset or restore),
    /// with its state cleared, and marks its seed as kept.
    pub fn restore_rule(&mut self, save: &RuleSave) -> Result<RuleRow> {
        checked(save)?;
        if save.default_key.is_none() {
            return Err(invalid("only a default rule is restored"));
        }
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM monitor_rules WHERE id=?1", [&save.id])?;
        tx.execute(
            INSERT,
            params![
                save.id,
                save.app_id,
                save.component_id,
                save.host_id,
                "default",
                save.default_key,
                save.version,
                save.muted_until_ms,
                save.rule_json
            ],
        )?;
        tx.execute(
            "UPDATE monitor_rule_seeds SET removed=0 WHERE rule_id=?1",
            [&save.id],
        )?;
        tx.commit()?;
        self.get_rule(&save.id)
    }

    /// The seeds of `app_id`, removed ones included.
    pub fn rule_seeds(&self, app_id: &str) -> Result<Vec<RuleSeed>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, subject, default_key, rule_id, removed FROM monitor_rule_seeds \
             WHERE app_id=?1 ORDER BY subject, default_key",
        )?;
        let rows = stmt.query_map([app_id], |r| {
            Ok(RuleSeed {
                app_id: r.get(0)?,
                subject: r.get(1)?,
                default_key: r.get(2)?,
                rule_id: r.get(3)?,
                removed: r.get::<_, i64>(4)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Every rule state.
    pub fn rule_states(&self) -> Result<Vec<RuleStateRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT rule_id, subject, state_json FROM monitor_rule_states")?;
        let rows = stmt.query_map([], |r| {
            Ok(RuleStateRow {
                rule_id: r.get(0)?,
                subject: r.get(1)?,
                state_json: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Keeps where `rule_id` stands for `subject`. A rule deleted meanwhile
    /// is skipped without an error.
    pub fn save_rule_state(&self, rule_id: &str, subject: &str, state_json: &str) -> Result<()> {
        checked_id(subject, "subject")?;
        checked_json(state_json)?;
        self.conn.execute(
            "INSERT INTO monitor_rule_states(rule_id, subject, state_json) \
             SELECT ?1, ?2, ?3 WHERE EXISTS(SELECT 1 FROM monitor_rules WHERE id=?1) \
             ON CONFLICT(rule_id, subject) DO UPDATE SET state_json=excluded.state_json, \
             updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')",
            params![rule_id, subject, state_json],
        )?;
        Ok(())
    }
}
