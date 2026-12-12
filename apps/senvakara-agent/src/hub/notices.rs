//! Incident and issue notices of the hub service (ADR-057, `docs/API.md`
//! §13.5).
//!
//! The hub runs as its own user and cannot write the agent's event log, and
//! the agent's socket is closed to it. Notices therefore wait in `hub.db`;
//! the agent asks for them on the hub's socket (`hub.notices.since`) and
//! appends them to its own log. Asking with a cursor also says that every
//! notice up to it is stored on the agent's side, so the hub deletes them.

use std::sync::{Arc, Mutex};

use senvakara_monitor_core::protocol::{ErrorCode, ErrorReply, NoticesPage, NoticesQuery, Role};
use serde_json::Value;

use super::store::HubStore;
use super::{log, EventSink, Hub};

/// The notice log in `hub.db`. The hub calls it only after it has let go
/// of its store, so taking the same lock here cannot deadlock.
pub(super) struct NoticeLog {
    store: Arc<Mutex<HubStore>>,
}

impl NoticeLog {
    pub(super) fn new(store: Arc<Mutex<HubStore>>) -> Self {
        Self { store }
    }
}

impl EventSink for NoticeLog {
    fn append(&self, ts: i64, kind: &str, body: &Value) {
        if let Err(error) = self.store.lock().unwrap().append_notice(ts, kind, body) {
            log(format_args!("cannot record a {kind} notice: {error}"));
        }
    }
}

impl Hub {
    /// The notices after the query's cursor, with this hub's roles
    /// (`hub.notices.since`).
    pub(crate) fn notices_since(&self, query: &NoticesQuery) -> Result<NoticesPage, ErrorReply> {
        let rows = self
            .store
            .lock()
            .unwrap()
            .notices_since(query.cursor, query.limit)
            .map_err(|error| {
                ErrorReply::new(
                    ErrorCode::Internal,
                    format!("the hub store failed: {error}"),
                )
            })?;
        let roles: Vec<Role> = self.roles.clone();
        Ok(NoticesPage {
            notices: rows.notices,
            next_cursor: rows.next_cursor,
            cursor_reset: rows.cursor_reset,
            roles,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::hub::testing::hub_with_notice_log as hub_with_log;

    fn since(hub: &Hub, cursor: u64, limit: u32) -> NoticesPage {
        hub.notices_since(&NoticesQuery { cursor, limit }).unwrap()
    }
    #[test]
    fn notices_wait_until_the_agent_has_stored_them() {
        let hub = hub_with_log();
        for n in 0..3 {
            hub.sink.append(100 + n, "hub.issue.new", &json!({"n": n}));
        }
        let page = since(&hub, 0, 2);
        assert_eq!(page.roles, [Role::HubErrors]);
        let seqs: Vec<u64> = page.notices.iter().map(|notice| notice.seq).collect();
        assert_eq!(seqs, [1, 2]);
        assert_eq!(page.notices[1].body, json!({"n": 1}));
        assert_eq!((page.next_cursor, page.cursor_reset), (2, false));
        // Asked again from the start: nothing was stored yet, nothing lost.
        assert_eq!(since(&hub, 0, 500).notices.len(), 3);
        // Asked from 2: the first two are gone, the third is sent.
        let rest = since(&hub, 2, 500);
        assert_eq!(rest.notices.len(), 1);
        assert_eq!(rest.next_cursor, 3);
        assert_eq!(since(&hub, 0, 500).notices.len(), 1, "1 and 2 deleted");
        let empty = since(&hub, 3, 500);
        assert!(empty.notices.is_empty());
        assert_eq!(empty.next_cursor, 3);
    }

    #[test]
    fn a_cursor_from_another_store_reads_from_the_start_and_deletes_nothing() {
        let hub = hub_with_log();
        hub.sink.append(100, "hub.incident.opened", &json!({}));
        let page = since(&hub, 40, 500);
        assert!(page.cursor_reset);
        assert_eq!(page.notices.len(), 1);
        assert_eq!(page.next_cursor, 1);
    }

    #[test]
    fn the_log_keeps_the_newest_notices_only() {
        let mut store = HubStore::open_in_memory(64 * 1024 * 1024).unwrap();
        // The cap of `store/notices.rs`.
        for n in 0..10_005 {
            store
                .append_notice(n as i64, "hub.issue.new", &json!({}))
                .unwrap();
        }
        let rows = store.notices_since(0, 1).unwrap();
        assert_eq!(rows.notices[0].seq, 6, "the five oldest went");
    }
}
