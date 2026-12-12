//! Notices waiting for the agent (ADR-057, migration `0005_notices.sql`).

use rusqlite::{params, OptionalExtension};
use senvakara_monitor_core::protocol::{Event, MAX_NOTICES_PER_PAGE};
use serde_json::Value;

use super::{HubStore, Result};

/// Notices kept while the agent does not collect them; older ones go.
const MAX_NOTICES: i64 = 10_000;

/// One page of notices: what follows the cursor, the cursor after them,
/// and whether the cursor was from another store.
pub(crate) struct NoticeRows {
    pub(crate) notices: Vec<Event>,
    pub(crate) next_cursor: u64,
    pub(crate) cursor_reset: bool,
}

impl HubStore {
    /// Records a notice; past [`MAX_NOTICES`] the oldest goes.
    pub(crate) fn append_notice(&mut self, ts: i64, kind: &str, body: &Value) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO notices (ts, kind, body) VALUES (?1, ?2, ?3)",
            params![ts, kind, body.to_string()],
        )?;
        let seq = tx.last_insert_rowid();
        tx.execute(
            "DELETE FROM notices WHERE seq <= ?1",
            [seq.saturating_sub(MAX_NOTICES)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Notices after `cursor`, oldest first, at most `limit` (capped at
    /// [`MAX_NOTICES_PER_PAGE`]). The agent stored every notice up to
    /// `cursor`, so they are deleted first. A cursor past the newest number
    /// ever given belongs to another store: nothing is deleted and the page
    /// starts at the oldest notice.
    pub(crate) fn notices_since(&mut self, cursor: u64, limit: u32) -> Result<NoticeRows> {
        let limit = limit.clamp(1, MAX_NOTICES_PER_PAGE);
        let issued: Option<i64> = self
            .conn
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name = 'notices'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let issued = issued.unwrap_or(0).max(0) as u64;
        let cursor_reset = cursor > issued;
        let cursor = if cursor_reset { 0 } else { cursor };
        let cursor_sql = i64::try_from(cursor).unwrap_or(i64::MAX);
        self.conn
            .execute("DELETE FROM notices WHERE seq <= ?1", [cursor_sql])?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT seq, ts, kind, body FROM notices WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![cursor_sql, limit], |r| {
            let body: String = r.get(3)?;
            Ok(Event {
                seq: r.get::<_, i64>(0)? as u64,
                ts: r.get(1)?,
                kind: r.get(2)?,
                body: serde_json::from_str(&body).unwrap_or(Value::String(body)),
            })
        })?;
        let notices: Vec<Event> = rows.collect::<rusqlite::Result<_>>()?;
        let next_cursor = notices.last().map_or(cursor, |notice| notice.seq);
        Ok(NoticeRows {
            notices,
            next_cursor,
            cursor_reset,
        })
    }
}
