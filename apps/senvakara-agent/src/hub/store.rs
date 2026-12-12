//! The hub's own SQLite file, `hub.db` in the hub's data directory
//! (`/var/lib/senvakara-hub`, ADR-057), with its own migrations
//! (`migrations/hub/`), size cap and pruning.
//!
//! Blocking: every method does disk I/O; the hub keeps one store behind a
//! mutex shared by the check workers, the intake workers and the request
//! threads.

mod checks;
mod history;
mod issues;
mod notices;
mod projects;
mod prune;
mod sourcemaps;
mod uploads;

pub(crate) use checks::{token_hash, PutRefused, StoredCheck};
pub(crate) use issues::{IssueFilter, NewEvent};
pub(crate) use prune::{hour_of, RollCheck, DAY_MS, HOUR_MS, RAW_DAYS};
pub(crate) use sourcemaps::{NewBundle, NewMap};

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/hub/0001_uptime.sql"),
    include_str!("../../migrations/hub/0002_errors.sql"),
    include_str!("../../migrations/hub/0003_sourcemaps.sql"),
    include_str!("../../migrations/hub/0004_paused.sql"),
    include_str!("../../migrations/hub/0005_notices.sql"),
];

/// Room kept below the cap for the write-ahead log.
const WAL_RESERVE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub(crate) enum HubStoreError {
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("hub store schema v{found} is newer than this agent supports (v{supported})")]
    TooNew { found: u32, supported: u32 },
    #[error("{0}")]
    Bad(String),
}

pub(crate) type Result<T> = std::result::Result<T, HubStoreError>;

pub(crate) struct HubStore {
    pub(super) conn: Connection,
    cap_bytes: u64,
}

impl HubStore {
    /// Opens or creates `hub.db` and brings its schema up to date.
    ///
    /// Fails when the file cannot be opened or written, or when its schema
    /// is newer than this agent.
    pub(crate) fn open(path: &Path, cap_bytes: u64) -> Result<Self> {
        Self::init(Connection::open(path)?, cap_bytes)
    }

    #[cfg(test)]
    pub(crate) fn open_in_memory(cap_bytes: u64) -> Result<Self> {
        Self::init(Connection::open_in_memory()?, cap_bytes)
    }

    fn init(conn: Connection, cap_bytes: u64) -> Result<Self> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "journal_size_limit", WAL_RESERVE_BYTES as i64)?;
        // 512 KiB of page cache and no memory map: the agent's budget.
        conn.pragma_update(None, "cache_size", -512)?;
        conn.pragma_update(None, "mmap_size", 0)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let mut store = Self { conn, cap_bytes };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<()> {
        let current: u32 = self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        let current = current as usize;
        if current > MIGRATIONS.len() {
            return Err(HubStoreError::TooNew {
                found: current as u32,
                supported: MIGRATIONS.len() as u32,
            });
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
            let tx = self.conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as u32)?;
            tx.commit()?;
        }
        Ok(())
    }

    /// Bytes of the pages in use.
    pub(crate) fn used_bytes(&self) -> Result<u64> {
        let pragma = |name: &str| -> Result<u64> {
            let value: i64 = self.conn.pragma_query_value(None, name, |r| r.get(0))?;
            Ok(value.max(0) as u64)
        };
        let pages = pragma("page_count")?.saturating_sub(pragma("freelist_count")?);
        Ok(pages * pragma("page_size")?)
    }

    /// The disk cap without the room for the write-ahead log.
    pub(crate) fn budget_bytes(&self) -> u64 {
        self.cap_bytes.saturating_sub(WAL_RESERVE_BYTES)
    }

    /// Gives free pages back to the file system and folds the log in.
    pub(crate) fn compact(&self) -> Result<()> {
        self.conn.execute_batch("PRAGMA incremental_vacuum;")?;
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    pub(crate) fn meta(&self, key: &str) -> Result<Option<i64>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub(crate) fn set_meta(&self, key: &str, value: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            rusqlite::params![key, value],
        )?;
        Ok(())
    }
}
