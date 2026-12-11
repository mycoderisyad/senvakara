//! The agent's metrics store (MON-IMPL-34, `MONITORING.md` §5.1, ADR-044).
//!
//! SQLite with the design MON-SPIKE-07 measured: one row per timestamp with
//! the values of every series packed into one blob, 16 KiB pages, and three
//! tiers: samples as collected (15 s by default) for 48 h, 1 min roll-ups
//! for 14 days, 15 min roll-ups for 180 days. A roll-up keeps min, max, sum
//! and count per series. [`Store::maintain`] rolls closed buckets up, prunes
//! by age, forgets silent series and prunes to the disk cap; the order in
//! which the cap drops data is in `prune.rs`.
//!
//! Series are registered by the name the collector gives them, an opaque
//! key here. Time is passed in by the caller (see `crate::clock`), so tests
//! run months of samples in seconds.
//!
//! Blocking: every method does disk I/O; the agent shares one store behind
//! a mutex between the scheduler and the request threads.

mod events;
mod follow;
mod packed;
mod prune;
mod read;
mod rollup;
mod rules;

pub use follow::SavedSources;
pub use read::{ReadPage, ReadPlan};
pub use rules::{StoredRules, MAX_EVENTS};

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use senvakara_monitor_core::protocol::{series_unit, SeriesEntry, Tier};

use crate::collector::Sample;

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_rules.sql"),
    include_str!("../migrations/0003_follow.sql"),
];

/// Page size MON-SPIKE-07 chose: 4 KiB pages cost 22 % to 34 % more space,
/// because a packed roll-up row of a few hundred series fills most of one.
pub const PAGE_SIZE: u32 = 16_384;

/// Default disk cap (`MONITORING.md` §5.1).
pub const DEFAULT_CAP_BYTES: u64 = 256 * 1024 * 1024;

/// Room kept below the cap for the write-ahead log, whose size is held near
/// 1 MiB by `journal_size_limit`.
pub const WAL_RESERVE_BYTES: u64 = 1024 * 1024;

/// Longest series name accepted; longer names are refused, not cut.
pub const MAX_NAME_LEN: usize = 200;

/// One tier: its table, the width of its buckets and how long it is kept.
#[derive(Debug)]
pub(crate) struct TierSpec {
    pub(crate) tier: Tier,
    pub(crate) table: &'static str,
    /// Bucket width in seconds; 0 for raw samples, which are not bucketed.
    pub(crate) step: i64,
    pub(crate) keep: i64,
}

const HOUR: i64 = 3_600;
const DAY: i64 = 24 * HOUR;

pub(crate) const RAW: TierSpec = TierSpec {
    tier: Tier::Raw,
    table: "raw",
    step: 0,
    keep: 48 * HOUR,
};

pub(crate) const MINUTE: TierSpec = TierSpec {
    tier: Tier::Minute,
    table: "m1",
    step: 60,
    keep: 14 * DAY,
};

pub(crate) const QUARTER: TierSpec = TierSpec {
    tier: Tier::QuarterHour,
    table: "m15",
    step: 900,
    keep: 180 * DAY,
};

pub(crate) fn spec(tier: Tier) -> &'static TierSpec {
    match tier {
        Tier::Raw => &RAW,
        Tier::Minute => &MINUTE,
        Tier::QuarterHour => &QUARTER,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("store schema v{found} is newer than this agent supports (v{supported})")]
    TooNew { found: u32, supported: u32 },
    #[error("no series named {0:?}")]
    UnknownSeries(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreOptions {
    /// The store is pruned to stay at or below this many bytes on disk.
    pub cap_bytes: u64,
    /// Most series the store knows at once (see `prune.rs`).
    pub max_series: u32,
    /// Seconds between raw samples; the step of the raw tier.
    pub sample_interval_secs: u32,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            cap_bytes: DEFAULT_CAP_BYTES,
            max_series: 2_000,
            sample_interval_secs: 15,
        }
    }
}

/// The samples of one tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tick {
    pub ts: i64,
    pub samples: Vec<Sample>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InsertReport {
    pub stored: usize,
    /// Samples refused: a bad name, or a new name while the store holds
    /// `max_series` series.
    pub refused: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MaintainReport {
    pub minutes_rolled: u64,
    pub quarters_rolled: u64,
    pub rows_aged_out: u64,
    pub rows_dropped_for_cap: u64,
    pub series_forgotten: u64,
    pub damaged_rows: u64,
    /// The store is still above its cap with only the newest hour left.
    pub over_cap: bool,
}

pub struct Store {
    conn: Connection,
    options: StoreOptions,
    /// Every known series by name, so a sample costs one lookup.
    ids: HashMap<String, Slot>,
}

#[derive(Debug, Clone, Copy)]
struct Slot {
    id: i64,
    /// The latest timestamp written for the series.
    seen: i64,
    /// `seen` moved in the insert under way and must be written.
    dirty: bool,
}

impl Store {
    /// Opens or creates the store file and brings its schema up to date.
    ///
    /// Fails when the file cannot be opened or written, or when its schema
    /// is newer than this agent.
    pub fn open(path: &Path, options: StoreOptions) -> Result<Self> {
        Self::init(Connection::open(path)?, options)
    }

    pub fn open_in_memory(options: StoreOptions) -> Result<Self> {
        Self::init(Connection::open_in_memory()?, options)
    }

    fn init(conn: Connection, options: StoreOptions) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // Page size and auto-vacuum take effect only before the first
        // table; on an existing file they are no-ops.
        conn.pragma_update(None, "page_size", PAGE_SIZE)?;
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // An application crash loses nothing committed; an OS crash may
        // lose the last commits but cannot corrupt a WAL database.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "journal_size_limit", WAL_RESERVE_BYTES as i64)?;
        conn.pragma_update(None, "wal_autocheckpoint", 64)?;
        conn.pragma_update(None, "cache_size", -512)?;
        conn.pragma_update(None, "mmap_size", 0)?;
        let mut store = Self {
            conn,
            options,
            ids: HashMap::new(),
        };
        store.migrate()?;
        store.load_ids()?;
        Ok(store)
    }

    pub fn schema_version(&self) -> Result<u32> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    fn migrate(&mut self) -> Result<()> {
        let current = self.schema_version()? as usize;
        if current > MIGRATIONS.len() {
            return Err(StoreError::TooNew {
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

    fn load_ids(&mut self) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare("SELECT name, id, last_seen FROM series")?;
        let rows = stmt.query_map([], |r| {
            let slot = Slot {
                id: r.get(1)?,
                seen: r.get(2)?,
                dirty: false,
            };
            Ok((r.get(0)?, slot))
        })?;
        self.ids = rows.collect::<rusqlite::Result<_>>()?;
        Ok(())
    }

    pub fn options(&self) -> StoreOptions {
        self.options
    }

    /// Writes the samples of `ticks` in one transaction. A second write
    /// for a timestamp already stored adds to its row; a series written
    /// twice for one timestamp keeps the later value.
    ///
    /// Fails when the database fails; nothing of `ticks` is stored then.
    pub fn insert(&mut self, ticks: &[Tick]) -> Result<InsertReport> {
        let result = self.insert_ticks(ticks);
        if result.is_err() {
            // The transaction rolled back: forget ids and times it made.
            self.load_ids()?;
        }
        result
    }

    fn insert_ticks(&mut self, ticks: &[Tick]) -> Result<InsertReport> {
        let max_series = self.options.max_series as usize;
        let tx = self.conn.transaction()?;
        let report = write_ticks(&tx, &mut self.ids, max_series, ticks, Merge::LastWins)?;
        tx.commit()?;
        Ok(report)
    }

    /// Rolls up closed buckets, prunes by age, forgets silent series and
    /// prunes to the disk cap, in that order.
    pub fn maintain(&mut self, now: i64) -> Result<MaintainReport> {
        let mut report = MaintainReport::default();
        let tx = self.conn.transaction()?;
        rollup::roll(&tx, now, &mut report)?;
        report.rows_aged_out = prune::by_age(&tx, now)?;
        let forgotten = prune::silent_series(&tx, now, self.options.max_series)?;
        tx.commit()?;
        report.series_forgotten = forgotten.len() as u64;
        for name in forgotten {
            self.ids.remove(&name);
        }
        let budget = self.options.cap_bytes.saturating_sub(WAL_RESERVE_BYTES);
        let (dropped, over) = prune::to_cap(&self.conn, now, budget)?;
        report.rows_dropped_for_cap = dropped;
        report.over_cap = over;
        if self.free_bytes()? > 0 {
            // Give freed pages back to the file system, then fold the
            // write-ahead log into the file so both shrink.
            self.conn.execute_batch("PRAGMA incremental_vacuum;")?;
            self.conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        }
        Ok(report)
    }

    /// Bytes of the database file (pages in use and free pages).
    pub fn size_bytes(&self) -> Result<u64> {
        Ok(page_count(&self.conn)? * u64::from(page_size(&self.conn)?))
    }

    fn free_bytes(&self) -> Result<u64> {
        let free: i64 = self
            .conn
            .pragma_query_value(None, "freelist_count", |r| r.get(0))?;
        Ok(free as u64 * u64::from(page_size(&self.conn)?))
    }

    /// Every series the store knows, by name.
    pub fn series(&self) -> Result<Vec<SeriesEntry>> {
        let mut stmt = self
            .conn
            .prepare("SELECT name, first_seen, last_seen FROM series ORDER BY name")?;
        let rows = stmt.query_map([], |r| {
            let name: String = r.get(0)?;
            let unit = series_unit(&name);
            Ok(SeriesEntry {
                first_seen: r.get(1)?,
                last_seen: r.get(2)?,
                unit: unit.map(|u| u.unit),
                scale: unit.map_or(1, |u| u.scale),
                name,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn series_count(&self) -> usize {
        self.ids.len()
    }

    /// Oldest and newest timestamp a tier holds, `None` when it is empty.
    pub fn span(&self, tier: Tier) -> Result<Option<(i64, i64)>> {
        let sql = format!("SELECT min(ts), max(ts) FROM {}", spec(tier).table);
        let span: (Option<i64>, Option<i64>) = self
            .conn
            .query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(span.0.zip(span.1))
    }

    /// Rows a tier holds.
    pub fn rows(&self, tier: Tier) -> Result<u64> {
        let sql = format!("SELECT count(*) FROM {}", spec(tier).table);
        let rows: i64 = self.conn.query_row(&sql, [], |r| r.get(0))?;
        Ok(rows as u64)
    }

    fn series_id(&self, name: &str) -> Result<i64> {
        self.conn
            .query_row("SELECT id FROM series WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or_else(|| StoreError::UnknownSeries(name.to_string()))
    }
}

/// How a value meets another of its series at one timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Merge {
    /// The later value stays: a measurement.
    LastWins,
    /// The values add up: a count of what happened (MON-IMPL-36).
    Add,
}

/// Writes the samples of `ticks` inside `tx`, registering new names in
/// `ids`. The caller commits, and reloads `ids` when the transaction fails.
fn write_ticks(
    tx: &rusqlite::Transaction<'_>,
    ids: &mut HashMap<String, Slot>,
    max_series: usize,
    ticks: &[Tick],
    merge: Merge,
) -> Result<InsertReport> {
    let mut report = InsertReport::default();
    let mut moved: Vec<String> = Vec::new();
    for tick in ticks {
        let mut row: Vec<(i64, i64)> = Vec::with_capacity(tick.samples.len());
        for sample in &tick.samples {
            let known = ids.len();
            let id = match ids.get_mut(&sample.name) {
                Some(slot) => {
                    if tick.ts > slot.seen {
                        slot.seen = tick.ts;
                        if !slot.dirty {
                            slot.dirty = true;
                            moved.push(sample.name.clone());
                        }
                    }
                    slot.id
                }
                None if !name_is_valid(&sample.name) || known >= max_series => {
                    report.refused += 1;
                    continue;
                }
                None => {
                    tx.execute(
                        "INSERT INTO series (name, first_seen, last_seen) VALUES (?1, ?2, ?2)",
                        params![sample.name, tick.ts],
                    )?;
                    let id = tx.last_insert_rowid();
                    let slot = Slot {
                        id,
                        seen: tick.ts,
                        dirty: false,
                    };
                    ids.insert(sample.name.clone(), slot);
                    id
                }
            };
            row.push((id, sample.value));
            report.stored += 1;
        }
        if row.is_empty() {
            continue;
        }
        let row = sorted_merged(row, merge);
        let added = tx.execute(
            "INSERT INTO raw (ts, v) VALUES (?1, ?2) ON CONFLICT (ts) DO NOTHING",
            params![tick.ts, packed::encode_raw(&row)],
        )?;
        if added == 0 {
            let old: Vec<u8> =
                tx.query_row("SELECT v FROM raw WHERE ts = ?1", [tick.ts], |r| r.get(0))?;
            // A damaged old row is replaced by the new values.
            let mut merged = packed::decode_raw(&old).unwrap_or_default();
            merged.extend(row);
            tx.execute(
                "UPDATE raw SET v = ?2 WHERE ts = ?1",
                params![tick.ts, packed::encode_raw(&sorted_merged(merged, merge))],
            )?;
        }
    }
    let mut update = tx.prepare_cached("UPDATE series SET last_seen = ?2 WHERE id = ?1")?;
    for name in moved {
        if let Some(slot) = ids.get_mut(&name) {
            update.execute(params![slot.id, slot.seen])?;
            slot.dirty = false;
        }
    }
    Ok(report)
}

/// Sorts `(id, value)` pairs by id and joins pairs of one id by `merge`.
fn sorted_merged(entries: Vec<(i64, i64)>, merge: Merge) -> Vec<(i64, i64)> {
    match merge {
        Merge::LastWins => sorted_last_wins(entries),
        Merge::Add => {
            let mut entries = entries;
            entries.sort_by_key(|entry| entry.0);
            let mut out: Vec<(i64, i64)> = Vec::with_capacity(entries.len());
            for (id, value) in entries {
                match out.last_mut() {
                    Some(last) if last.0 == id => last.1 = last.1.saturating_add(value),
                    _ => out.push((id, value)),
                }
            }
            out
        }
    }
}

/// Sorts `(id, value)` pairs by id; of two pairs with one id the later one
/// in `entries` stays.
fn sorted_last_wins(mut entries: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    if entries.is_sorted_by(|a, b| a.0 < b.0) {
        return entries;
    }
    // A stable sort keeps the order of equal ids.
    entries.sort_by_key(|entry| entry.0);
    let mut out: Vec<(i64, i64)> = Vec::with_capacity(entries.len());
    for entry in entries {
        match out.last_mut() {
            Some(last) if last.0 == entry.0 => *last = entry,
            _ => out.push(entry),
        }
    }
    out
}

/// A name is any text of 1 to [`MAX_NAME_LEN`] bytes without control
/// characters; its meaning belongs to the collector.
fn name_is_valid(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_NAME_LEN && !name.chars().any(char::is_control)
}

fn page_count(conn: &Connection) -> Result<u64> {
    let pages: i64 = conn.pragma_query_value(None, "page_count", |r| r.get(0))?;
    Ok(pages as u64)
}

fn page_size(conn: &Connection) -> Result<u32> {
    Ok(conn.pragma_query_value(None, "page_size", |r| r.get(0))?)
}

/// Bytes of the pages in use (the file without its free pages).
pub(crate) fn used_bytes(conn: &Connection) -> Result<u64> {
    let free: i64 = conn.pragma_query_value(None, "freelist_count", |r| r.get(0))?;
    Ok(page_count(conn)?.saturating_sub(free as u64) * u64::from(page_size(conn)?))
}

#[cfg(test)]
mod tests;
