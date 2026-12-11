//! Pruning by age, by series count and by the disk cap.
//!
//! **Age.** Each tier keeps its documented length (48 h, 14 days, 180
//! days), but a row is never removed before it has been rolled up into the
//! next tier. Events are kept as long as the longest tier, and at most the
//! newest [`MAX_EVENTS`](super::MAX_EVENTS).
//!
//! **Series.** A series not reported for 180 days is forgotten. When the
//! store holds more than 90 % of `max_series`, the series silent the longest
//! (at least an hour) are forgotten until it holds 90 %, so new names fit
//! again. A forgotten series' values stay in old rows under an id that is
//! never reused, and leave with those rows.
//!
//! **Disk cap.** When the pages in use exceed the cap (less the room kept
//! for the write-ahead log), the oldest rows go first, in this order, until
//! the store fits:
//!
//! 1. 1 min rows older than 48 h: the largest tier per day (MON-SPIKE-07),
//!    and that span is still covered at 15 min;
//! 2. 15 min rows older than 14 days;
//! 3. 1 min and then 15 min rows older than one hour;
//! 4. raw rows older than one hour.
//!
//! So the last 48 h at full resolution are the last thing given up, as the
//! spike recommended, and the newest hour is never dropped: a store that
//! does not fit even then reports `over_cap`, and the cap is too small for
//! the host.

use rusqlite::{params, Connection, Transaction};

use super::rollup::progress;
use super::{used_bytes, Result, TierSpec, DAY, HOUR, MINUTE, QUARTER, RAW};

pub(super) fn by_age(tx: &Transaction<'_>, now: i64) -> Result<u64> {
    let (minutes_done, quarters_done) = progress(tx)?;
    let mut removed = 0;
    // Rows not rolled up yet stay, whatever their age.
    let raw_cutoff = (now - RAW.keep).min(minutes_done.unwrap_or(i64::MIN));
    let minute_cutoff = (now - MINUTE.keep).min(quarters_done.unwrap_or(i64::MIN));
    for (spec, cutoff) in [
        (&RAW, raw_cutoff),
        (&MINUTE, minute_cutoff),
        (&QUARTER, now - QUARTER.keep),
    ] {
        let sql = format!("DELETE FROM {} WHERE ts < ?1", spec.table);
        removed += tx.execute(&sql, [cutoff])? as u64;
    }
    tx.execute("DELETE FROM events WHERE ts < ?1", [now - QUARTER.keep])?;
    tx.execute(
        "DELETE FROM events WHERE seq <= (SELECT max(seq) FROM events) - ?1",
        [super::MAX_EVENTS],
    )?;
    Ok(removed)
}

/// Forgets silent series; returns their names.
pub(super) fn silent_series(
    tx: &Transaction<'_>,
    now: i64,
    max_series: u32,
) -> Result<Vec<String>> {
    let mut names = Vec::new();
    {
        let mut stmt = tx.prepare("DELETE FROM series WHERE last_seen < ?1 RETURNING name")?;
        let rows = stmt.query_map([now - QUARTER.keep], |r| r.get(0))?;
        for name in rows {
            names.push(name?);
        }
    }
    let count: i64 = tx.query_row("SELECT count(*) FROM series", [], |r| r.get(0))?;
    let keep = i64::from(max_series) * 9 / 10;
    if count > keep {
        let mut stmt = tx.prepare(
            "DELETE FROM series WHERE id IN (SELECT id FROM series WHERE last_seen < ?1 \
             ORDER BY last_seen LIMIT ?2) RETURNING name",
        )?;
        let rows = stmt.query_map(params![now - HOUR, count - keep], |r| r.get(0))?;
        for name in rows {
            names.push(name?);
        }
    }
    Ok(names)
}

/// The order in which the cap drops rows: a tier and how much of its newest
/// span that step keeps.
const CAP_STEPS: [(&TierSpec, i64); 5] = [
    (&MINUTE, 48 * HOUR),
    (&QUARTER, 14 * DAY),
    (&MINUTE, HOUR),
    (&QUARTER, HOUR),
    (&RAW, HOUR),
];

/// Drops the oldest rows in the order of [`CAP_STEPS`] until the pages in
/// use fit in `budget` bytes. Returns the rows dropped and whether the
/// store is still above the budget.
pub(super) fn to_cap(conn: &Connection, now: i64, budget: u64) -> Result<(u64, bool)> {
    let mut dropped = 0;
    for (spec, keep) in CAP_STEPS {
        let cutoff = now - keep;
        let span = format!("SELECT min(ts), max(ts) FROM {}", spec.table);
        let delete = format!("DELETE FROM {} WHERE ts < ?1", spec.table);
        loop {
            if used_bytes(conn)? <= budget {
                return Ok((dropped, false));
            }
            let (oldest, newest): (Option<i64>, Option<i64>) =
                conn.query_row(&span, [], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let Some((oldest, newest)) = oldest.zip(newest).filter(|(old, _)| *old < cutoff) else {
                break;
            };
            // About 5 % of the tier's span per round, so a store just over
            // its cap loses little and one far over it needs few rounds.
            // Bounds only, never a count: a count reads every page.
            let slice = ((newest - oldest) / 20).max(spec.step).max(1);
            let until = (oldest + slice).min(cutoff);
            dropped += conn.execute(&delete, [until])? as u64;
        }
    }
    Ok((dropped, used_bytes(conn)? > budget))
}
