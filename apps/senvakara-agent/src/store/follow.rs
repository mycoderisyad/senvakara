//! The log sources and the followers' positions (MON-IMPL-36, migration
//! 0003). Positions and the counts of the lines before them are written in
//! one transaction, so a line is counted once whatever stops the agent.

use rusqlite::{params, OptionalExtension};

use super::{write_ticks, InsertReport, Merge, Result, Store, Tick};
use crate::collector::Sample;

/// What the store holds for the followers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedSources {
    /// The source list's version and JSON, `None` before the first push.
    pub set: Option<(u64, String)>,
    /// `(source, position JSON, saved_at)`.
    pub positions: Vec<(String, String, i64)>,
}

impl Store {
    pub fn load_sources(&self) -> Result<SavedSources> {
        let set = self
            .conn
            .query_row(
                "SELECT version, body FROM source_set WHERE id = 1",
                [],
                |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get(1)?)),
            )
            .optional()?;
        let mut stmt = self
            .conn
            .prepare("SELECT source, position, saved_at FROM positions ORDER BY source")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(SavedSources {
            set,
            positions: rows.collect::<rusqlite::Result<_>>()?,
        })
    }

    /// Replaces the source list and forgets the positions of `drop`.
    pub fn save_source_set(&mut self, version: u64, body: &str, drop: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO source_set (id, version, body) VALUES (1, ?1, ?2) \
             ON CONFLICT (id) DO UPDATE SET version = ?1, body = ?2",
            params![i64::try_from(version).unwrap_or(i64::MAX), body],
        )?;
        for source in drop {
            tx.execute("DELETE FROM positions WHERE source = ?1", [source])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Writes, in one transaction, the positions `(source, JSON)` saved at
    /// `now`, the counts that add to the sample of the interval holding
    /// `now`, and the gauges that replace theirs there.
    ///
    /// Fails when the database fails; nothing is written then.
    pub fn commit_follow(
        &mut self,
        now: i64,
        positions: &[(String, String)],
        counts: Vec<Sample>,
        gauges: Vec<Sample>,
    ) -> Result<InsertReport> {
        let result = self.write_follow(now, positions, counts, gauges);
        if result.is_err() {
            self.load_ids()?;
        }
        result
    }

    fn write_follow(
        &mut self,
        now: i64,
        positions: &[(String, String)],
        counts: Vec<Sample>,
        gauges: Vec<Sample>,
    ) -> Result<InsertReport> {
        let interval = i64::from(self.options.sample_interval_secs.max(1));
        let ts = now.div_euclid(interval) * interval;
        let max_series = self.options.max_series as usize;
        let tx = self.conn.transaction()?;
        {
            let mut upsert = tx.prepare_cached(
                "INSERT INTO positions (source, position, saved_at) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (source) DO UPDATE SET position = ?2, saved_at = ?3",
            )?;
            for (source, position) in positions {
                upsert.execute(params![source, position, now])?;
            }
        }
        let mut report = InsertReport::default();
        for (samples, merge) in [(counts, Merge::Add), (gauges, Merge::LastWins)] {
            let tick = Tick { ts, samples };
            let done = write_ticks(&tx, &mut self.ids, max_series, &[tick], merge)?;
            report.stored += done.stored;
            report.refused += done.refused;
        }
        tx.commit()?;
        Ok(report)
    }
}
