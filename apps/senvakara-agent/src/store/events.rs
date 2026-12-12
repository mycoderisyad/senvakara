//! Events the agent recorded, read by cursor (`events.since`).
//!
//! Rule transitions (MON-IMPL-37), what collectors tell once and the
//! notices of the hub service (ADR-057) are events. They are kept 180 days and at most the newest
//! [`MAX_EVENTS`](super::MAX_EVENTS); a cursor older than the oldest kept
//! event gets an answer that counts the events it missed.

use rusqlite::{params, OptionalExtension};
use senvakara_monitor_core::protocol::{Event, EventsPage, MAX_EVENTS_PER_PAGE};
use serde_json::Value;

use super::{Result, Store};

/// The `meta` key of the hub's notice cursor.
const HUB_CURSOR: &str = "hub:notices";

impl Store {
    /// Records an event and returns its sequence number, the cursor after
    /// it.
    pub fn append_event(&mut self, ts: i64, kind: &str, body: &Value) -> Result<u64> {
        self.conn.execute(
            "INSERT INTO events (ts, kind, body) VALUES (?1, ?2, ?3)",
            params![ts, kind, body.to_string()],
        )?;
        Ok(self.conn.last_insert_rowid() as u64)
    }

    /// Records an event unless one with `key` was recorded before in this
    /// store; returns its sequence number, or `None` when it was not new.
    /// For what a collector says once, such as an unsupported layout.
    pub fn append_event_once(
        &mut self,
        key: &str,
        ts: i64,
        kind: &str,
        body: &Value,
    ) -> Result<Option<u64>> {
        let tx = self.conn.transaction()?;
        let added = tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO NOTHING",
            params![format!("once:{key}"), ts],
        )?;
        if added == 0 {
            return Ok(None);
        }
        tx.execute(
            "INSERT INTO events (ts, kind, body) VALUES (?1, ?2, ?3)",
            params![ts, kind, body.to_string()],
        )?;
        let seq = tx.last_insert_rowid() as u64;
        tx.commit()?;
        Ok(Some(seq))
    }

    /// The cursor of the hub's notices the agent has stored (ADR-057); 0
    /// before the first.
    pub fn hub_cursor(&self) -> Result<u64> {
        let value: Option<i64> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [HUB_CURSOR], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(value.unwrap_or(0).max(0) as u64)
    }

    /// Appends the hub's notices as events, in order, and saves `cursor`
    /// with them in one transaction, so a notice is neither lost nor stored
    /// twice when the agent stops in between.
    pub fn import_hub_notices(&mut self, notices: &[Event], cursor: u64) -> Result<()> {
        let tx = self.conn.transaction()?;
        for notice in notices {
            tx.execute(
                "INSERT INTO events (ts, kind, body) VALUES (?1, ?2, ?3)",
                params![notice.ts, notice.kind, notice.body.to_string()],
            )?;
        }
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![HUB_CURSOR, i64::try_from(cursor).unwrap_or(i64::MAX)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Events after `cursor`, oldest first, at most `limit` (capped at
    /// [`MAX_EVENTS_PER_PAGE`]). A body that is not JSON (it never should
    /// be) comes back as a JSON string.
    ///
    /// Sequence numbers have no holes but those pruning makes, so the
    /// events between `cursor` and the oldest kept one were dropped and are
    /// counted in [`EventsPage::dropped`]. A cursor past the newest number
    /// ever given belongs to another store and reads from the start.
    pub fn events_since(&self, cursor: u64, limit: u32) -> Result<EventsPage> {
        let limit = limit.clamp(1, MAX_EVENTS_PER_PAGE);
        let issued: Option<i64> = self
            .conn
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name = 'events'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let issued = issued.unwrap_or(0).max(0) as u64;
        let cursor_reset = cursor > issued;
        let cursor = if cursor_reset { 0 } else { cursor };
        let oldest: Option<i64> = self
            .conn
            .query_row("SELECT min(seq) FROM events", [], |r| r.get(0))?;
        let first_kept = oldest.map_or(issued + 1, |seq| seq as u64);
        let dropped = first_kept.saturating_sub(cursor + 1);
        let cursor_sql = i64::try_from(cursor).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare_cached(
            "SELECT seq, ts, kind, body FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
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
        let events: Vec<Event> = rows.collect::<rusqlite::Result<_>>()?;
        let next_cursor = events.last().map_or(cursor, |event| event.seq);
        Ok(EventsPage {
            events,
            next_cursor,
            dropped,
            cursor_reset,
        })
    }
}
