//! Roll-up of closed buckets from tier to tier.
//!
//! A bucket is closed when its end has passed: a minute once `now` is past
//! it, a quarter hour once every minute in it is rolled up. Each tier keeps
//! in `meta` the start of the first bucket it has not rolled up yet, so a
//! restart neither repeats nor skips a bucket. Samples that arrive for a
//! bucket already rolled up stay in the raw tier only.

use rusqlite::{params, OptionalExtension, Transaction};

use super::packed::{self, Agg};
use super::{MaintainReport, Result, TierSpec, MINUTE, QUARTER, RAW};

const MINUTE_NEXT: &str = "m1_next";
const QUARTER_NEXT: &str = "m15_next";

pub(super) fn roll(tx: &Transaction<'_>, now: i64, report: &mut MaintainReport) -> Result<()> {
    let minutes_closed = floor(now, MINUTE.step);
    let (minutes, damaged) = roll_tier(tx, &RAW, &MINUTE, minutes_closed, MINUTE_NEXT)?;
    report.minutes_rolled += minutes;
    report.damaged_rows += damaged;

    let minutes_done = next_bucket(tx, MINUTE_NEXT)?.unwrap_or(i64::MIN);
    let quarters_closed = floor(now, QUARTER.step).min(floor(minutes_done, QUARTER.step));
    let (quarters, damaged) = roll_tier(tx, &MINUTE, &QUARTER, quarters_closed, QUARTER_NEXT)?;
    report.quarters_rolled += quarters;
    report.damaged_rows += damaged;
    Ok(())
}

/// Start of the first bucket of the tier behind `key` not rolled up yet,
/// `None` before the first roll-up.
pub(super) fn next_bucket(tx: &Transaction<'_>, key: &str) -> Result<Option<i64>> {
    Ok(tx
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()?)
}

/// The roll-up progress of the minute and the quarter-hour tier.
pub(super) fn progress(tx: &Transaction<'_>) -> Result<(Option<i64>, Option<i64>)> {
    Ok((
        next_bucket(tx, MINUTE_NEXT)?,
        next_bucket(tx, QUARTER_NEXT)?,
    ))
}

fn floor(ts: i64, step: i64) -> i64 {
    ts.div_euclid(step) * step
}

/// Rolls the rows of `src` from the recorded progress up to `closed_end`
/// into buckets of `dst`. Returns the buckets written and the damaged rows
/// skipped.
fn roll_tier(
    tx: &Transaction<'_>,
    src: &TierSpec,
    dst: &TierSpec,
    closed_end: i64,
    key: &str,
) -> Result<(u64, u64)> {
    let start = next_bucket(tx, key)?.unwrap_or(i64::MIN);
    if start >= closed_end {
        return Ok((0, 0));
    }
    let select = format!(
        "SELECT ts, v FROM {} WHERE ts >= ?1 AND ts < ?2 ORDER BY ts",
        src.table
    );
    let insert = format!(
        "INSERT OR REPLACE INTO {} (ts, v) VALUES (?1, ?2)",
        dst.table
    );
    let mut insert = tx.prepare(&insert)?;
    let mut stmt = tx.prepare(&select)?;
    let mut rows = stmt.query(params![start, closed_end])?;
    let (mut buckets, mut damaged) = (0u64, 0u64);
    let mut current: Option<(i64, Vec<(i64, Agg)>)> = None;
    while let Some(row) = rows.next()? {
        let ts: i64 = row.get(0)?;
        let blob: Vec<u8> = row.get(1)?;
        let bucket = floor(ts, dst.step);
        if current.as_ref().is_some_and(|(b, _)| *b != bucket) {
            if let Some((b, aggs)) = current.take().filter(|(_, aggs)| !aggs.is_empty()) {
                insert.execute(params![b, packed::encode_agg(&aggs)])?;
                buckets += 1;
            }
        }
        let (_, aggs) = current.get_or_insert_with(|| (bucket, Vec::new()));
        let entries = if src.step == 0 {
            packed::decode_raw(&blob).map(|entries| {
                entries
                    .into_iter()
                    .map(|(id, v)| (id, Agg::of(v)))
                    .collect()
            })
        } else {
            packed::decode_agg(&blob)
        };
        match entries {
            Some(entries) => packed::merge_sorted(aggs, entries),
            None => damaged += 1,
        }
    }
    if let Some((b, aggs)) = current {
        if !aggs.is_empty() {
            insert.execute(params![b, packed::encode_agg(&aggs)])?;
            buckets += 1;
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![key, closed_end],
    )?;
    Ok((buckets, damaged))
}
