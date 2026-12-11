//! Events the agent recorded, read by cursor (`events.since`).
//!
//! Only the shape exists in this task: rules, which raise the events, are a
//! later task. Events are kept as long as the longest tier.

use rusqlite::params;
use senvakara_monitor_core::protocol::{Event, EventsPage, MAX_EVENTS_PER_PAGE};
use serde_json::Value;

use super::{Result, Store};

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

    /// Events after `cursor`, oldest first, at most `limit` (capped at
    /// [`MAX_EVENTS_PER_PAGE`]). A body that is not JSON (it never should
    /// be) comes back as a JSON string.
    pub fn events_since(&self, cursor: u64, limit: u32) -> Result<EventsPage> {
        let limit = limit.clamp(1, MAX_EVENTS_PER_PAGE);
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
        })
    }
}
