//! The alert inbox (schema v14): one entry per app and rule, with its
//! events, acknowledge, timed mute and the "seen" mark the unread counts
//! come from.

use crate::{new_id, Db, Result, StorageError};
use rusqlite::{params, OptionalExtension, Row};

use super::rules::MAX_RULE_JSON_LEN;

/// The events kept per entry; older ones go first.
pub const MAX_INBOX_EVENTS: usize = 200;
/// The entries one listing returns at most.
const MAX_LISTED: i64 = 500;
const SEVERITIES: &[&str] = &["info", "warning", "critical"];

/// A stored inbox entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRow {
    pub id: String,
    pub app_id: String,
    pub rule_id: String,
    pub rule_name: String,
    pub severity: String,
    pub open: bool,
    pub first_ms: i64,
    pub last_ms: i64,
    pub acknowledged: bool,
    pub muted_until_ms: Option<i64>,
    pub seen: bool,
    pub entry_json: String,
    pub target_json: String,
}

/// What a folded entry stores. `id` is `None` for a new entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxSave {
    pub id: Option<String>,
    pub app_id: String,
    pub rule_id: String,
    pub rule_name: String,
    pub severity: String,
    pub open: bool,
    pub first_ms: i64,
    pub last_ms: i64,
    pub entry_json: String,
    pub target_json: String,
    /// The entry started firing again after it had closed: its
    /// acknowledge and mute end.
    pub reopened: bool,
}

const SELECT: &str = "SELECT id, app_id, rule_id, rule_name, severity, open, first_ms, last_ms, \
     acknowledged, muted_until_ms, seen, entry_json, target_json FROM monitor_inbox";

fn map_row(r: &Row<'_>) -> rusqlite::Result<InboxRow> {
    Ok(InboxRow {
        id: r.get(0)?,
        app_id: r.get(1)?,
        rule_id: r.get(2)?,
        rule_name: r.get(3)?,
        severity: r.get(4)?,
        open: r.get::<_, i64>(5)? != 0,
        first_ms: r.get(6)?,
        last_ms: r.get(7)?,
        acknowledged: r.get::<_, i64>(8)? != 0,
        muted_until_ms: r.get(9)?,
        seen: r.get::<_, i64>(10)? != 0,
        entry_json: r.get(11)?,
        target_json: r.get(12)?,
    })
}

fn checked(save: &InboxSave) -> Result<()> {
    if !SEVERITIES.contains(&save.severity.as_str()) {
        return Err(StorageError::Invalid(format!(
            "unknown severity {}",
            save.severity
        )));
    }
    for json in [&save.entry_json, &save.target_json] {
        if json.is_empty() || json.len() > MAX_RULE_JSON_LEN {
            return Err(StorageError::Invalid(
                "inbox JSON is empty or too long".into(),
            ));
        }
    }
    Ok(())
}

impl Db {
    /// Entries of `app_id` (or every app), open ones first, then newest.
    pub fn list_inbox(&self, app_id: Option<&str>) -> Result<Vec<InboxRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "{SELECT} WHERE ?1 IS NULL OR app_id=?1 ORDER BY open DESC, last_ms DESC, id \
             LIMIT {MAX_LISTED}"
        ))?;
        let rows = stmt.query_map([app_id], map_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_inbox(&self, id: &str) -> Result<InboxRow> {
        self.conn
            .query_row(&format!("{SELECT} WHERE id=?1"), [id], map_row)
            .optional()?
            .ok_or_else(|| StorageError::NotFound(format!("inbox entry {id}")))
    }

    /// The entries of one rule in one app that a new event may join: open
    /// ones and those that changed since `since_ms`, oldest first.
    pub fn inbox_to_fold(
        &self,
        app_id: &str,
        rule_id: &str,
        since_ms: i64,
    ) -> Result<Vec<InboxRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "{SELECT} WHERE app_id=?1 AND rule_id=?2 AND (open=1 OR last_ms>=?3) \
             ORDER BY first_ms, id"
        ))?;
        let rows = stmt.query_map(params![app_id, rule_id, since_ms], map_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Stores a folded entry and marks it unseen; returns its id.
    pub fn save_inbox(&self, save: &InboxSave) -> Result<String> {
        checked(save)?;
        let id = match &save.id {
            Some(id) => {
                let n = self.conn.execute(
                    "UPDATE monitor_inbox SET rule_name=?2, severity=?3, open=?4, first_ms=?5, \
                     last_ms=?6, entry_json=?7, target_json=?8, seen=0, \
                     acknowledged=CASE WHEN ?9 THEN 0 ELSE acknowledged END, \
                     muted_until_ms=CASE WHEN ?9 THEN NULL ELSE muted_until_ms END \
                     WHERE id=?1",
                    params![
                        id,
                        save.rule_name,
                        save.severity,
                        save.open,
                        save.first_ms,
                        save.last_ms,
                        save.entry_json,
                        save.target_json,
                        save.reopened
                    ],
                )?;
                if n == 0 {
                    return Err(StorageError::NotFound(format!("inbox entry {id}")));
                }
                id.clone()
            }
            None => {
                let id = new_id("alert");
                self.conn.execute(
                    "INSERT INTO monitor_inbox(id, app_id, rule_id, rule_name, severity, open, \
                     first_ms, last_ms, entry_json, target_json) \
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        id,
                        save.app_id,
                        save.rule_id,
                        save.rule_name,
                        save.severity,
                        save.open,
                        save.first_ms,
                        save.last_ms,
                        save.entry_json,
                        save.target_json
                    ],
                )?;
                id
            }
        };
        Ok(id)
    }

    /// Adds an event to an entry, keeping the newest [`MAX_INBOX_EVENTS`].
    pub fn add_inbox_event(&self, entry_id: &str, at_ms: i64, event_json: &str) -> Result<()> {
        if event_json.is_empty() || event_json.len() > MAX_RULE_JSON_LEN {
            return Err(StorageError::Invalid(
                "event JSON is empty or too long".into(),
            ));
        }
        self.conn.execute(
            "INSERT INTO monitor_inbox_events(entry_id, at_ms, event_json) VALUES(?1, ?2, ?3)",
            params![entry_id, at_ms, event_json],
        )?;
        self.conn.execute(
            "DELETE FROM monitor_inbox_events WHERE entry_id=?1 AND rowid NOT IN \
             (SELECT rowid FROM monitor_inbox_events WHERE entry_id=?1 \
              ORDER BY at_ms DESC, rowid DESC LIMIT ?2)",
            params![entry_id, MAX_INBOX_EVENTS as i64],
        )?;
        Ok(())
    }

    /// The events of an entry, oldest first.
    pub fn inbox_events(&self, entry_id: &str) -> Result<Vec<(i64, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT at_ms, event_json FROM monitor_inbox_events WHERE entry_id=?1 \
             ORDER BY at_ms, rowid",
        )?;
        let rows = stmt.query_map([entry_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn acknowledge_inbox(&self, id: &str) -> Result<()> {
        self.set_inbox(id, "acknowledged=1, seen=1", None)
    }

    /// Mutes an entry until `until_ms`, or unmutes it.
    pub fn mute_inbox(&self, id: &str, until_ms: Option<i64>) -> Result<()> {
        self.set_inbox(id, "muted_until_ms=?2, seen=1", until_ms)
    }

    fn set_inbox(&self, id: &str, set: &str, value: Option<i64>) -> Result<()> {
        let sql = format!("UPDATE monitor_inbox SET {set} WHERE id=?1");
        let n = if set.contains("?2") {
            self.conn.execute(&sql, params![id, value])?
        } else {
            self.conn.execute(&sql, [id])?
        };
        if n == 0 {
            return Err(StorageError::NotFound(format!("inbox entry {id}")));
        }
        Ok(())
    }

    /// Marks every entry of `app_id` as seen.
    pub fn mark_inbox_seen(&self, app_id: &str) -> Result<()> {
        self.conn
            .execute("UPDATE monitor_inbox SET seen=1 WHERE app_id=?1", [app_id])?;
        Ok(())
    }

    /// Per app, the entries not seen and not acknowledged.
    pub fn inbox_unread(&self) -> Result<Vec<(String, u32)>> {
        let mut stmt = self.conn.prepare(
            "SELECT app_id, COUNT(*) FROM monitor_inbox WHERE seen=0 AND acknowledged=0 \
             GROUP BY app_id ORDER BY app_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Deletes closed entries that last changed before `before_ms`.
    pub fn prune_inbox(&self, before_ms: i64) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM monitor_inbox WHERE open=0 AND last_ms<?1",
            [before_ms],
        )?)
    }
}
