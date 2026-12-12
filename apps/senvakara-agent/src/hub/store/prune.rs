//! Hourly roll-up, retention and the size cap of `hub.db`.
//!
//! Retention: raw results 31 days (a month of detail for the response-time
//! chart and the incident view), hourly roll-ups and closed incidents 400
//! days (a year with room to compare the same month). Each hour keeps its
//! result counts, response time min/max/sum/count and its
//! `uptime::availability`, so a percentage over a year is a sum of hours.
//!
//! Error events are kept 90 days (an issue's first event stays), and
//! events and issue rows within each project's quota as they are stored
//! (`issues.rs`).
//!
//! The size cap (`hub_store_cap_mb`) deletes, a round at a time: the
//! oldest day of raw results, then the oldest error events other than
//! first events, then the resolved and ignored issues seen least recently
//! (with their events), then the oldest day of hours, then the oldest
//! closed incidents, then the oldest first events. It never touches
//! checks, open incidents, maintenance windows, projects or open issues.

use senvakara_monitor_core::protocol::HourRow;
use senvakara_monitor_core::uptime::{availability, MaintenanceWindow, Outcome};

use super::{HubStore, Result};

pub(crate) const HOUR_MS: i64 = 3_600_000;
pub(crate) const DAY_MS: i64 = 24 * HOUR_MS;
pub(crate) const RAW_DAYS: i64 = 31;
pub(crate) const HOURLY_DAYS: i64 = 400;
pub(crate) const INCIDENT_DAYS: i64 = 400;
/// Hours rolled up per call, so one call holds the store briefly; the
/// maintenance pass runs every ten minutes and catches up 48 hours each.
const MAX_HOURS_PER_ROLL: i64 = 48;
/// Rounds of deleting for the size cap per call.
const MAX_CAP_ROUNDS: u32 = 64;

/// What the roll-up needs of one check.
pub(crate) struct RollCheck {
    pub(crate) id: String,
    pub(crate) interval_secs: u64,
    pub(crate) maintenance: Vec<MaintenanceWindow>,
}

/// What one maintenance pass removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pruned {
    pub(crate) results: usize,
    pub(crate) hours: usize,
    pub(crate) incidents: usize,
    pub(crate) events: usize,
    pub(crate) issues: usize,
}

/// Two intervals: how long one result stands for (`uptime::availability`).
fn carry(interval_secs: u64) -> i64 {
    i64::try_from(interval_secs)
        .unwrap_or(i64::MAX)
        .saturating_mul(2_000)
}

pub(crate) fn hour_of(ms: i64) -> i64 {
    ms.div_euclid(HOUR_MS) * HOUR_MS
}

impl HubStore {
    /// Rolls up the complete hours not rolled up yet, at most
    /// [`MAX_HOURS_PER_ROLL`], skipping hours no result reaches; returns
    /// how many were rolled up.
    pub(crate) fn roll_up(&self, now_ms: i64, checks: &[RollCheck]) -> Result<i64> {
        let oldest_raw = hour_of(now_ms - RAW_DAYS * DAY_MS);
        let end = hour_of(now_ms);
        // How far back a result reaches into a later hour.
        let reach = checks
            .iter()
            .map(|check| carry(check.interval_secs))
            .max()
            .unwrap_or(0);
        let done = self.meta("rolled_up_to_ms")?.unwrap_or(oldest_raw);
        let Some(mut hour) = self.next_hour(done.max(oldest_raw), reach)? else {
            return Ok(0);
        };
        let tx = self.conn.unchecked_transaction()?;
        let mut rolled = 0;
        while hour + HOUR_MS <= end && rolled < MAX_HOURS_PER_ROLL {
            for check in checks {
                self.roll_hour(check, hour)?;
            }
            rolled += 1;
            hour = self.next_hour(hour + HOUR_MS, reach)?.unwrap_or(end);
        }
        self.set_meta("rolled_up_to_ms", hour.min(end))?;
        tx.commit()?;
        Ok(rolled)
    }

    /// The first hour from `from` that a stored result reaches.
    fn next_hour(&self, from: i64, reach: i64) -> Result<Option<i64>> {
        let next: Option<i64> = self.conn.query_row(
            "SELECT MIN(at_ms) FROM results WHERE at_ms >= ?1",
            [from.saturating_sub(reach)],
            |row| row.get(0),
        )?;
        Ok(next.map(|at| hour_of(at).max(from)))
    }

    fn roll_hour(&self, check: &RollCheck, hour: i64) -> Result<()> {
        let from = hour.saturating_sub(carry(check.interval_secs));
        let results = self.outcomes(&check.id, from, hour + HOUR_MS)?;
        if results.is_empty() {
            // No row: an hour without any result counts as no data.
            return Ok(());
        }
        let mut row = HourRow {
            hour_ms: hour,
            up: 0,
            down: 0,
            not_run: 0,
            response_min_ms: None,
            response_max_ms: None,
            response_mean_ms: None,
            availability: availability(
                &results,
                check.interval_secs,
                hour,
                hour + HOUR_MS,
                &check.maintenance,
            ),
        };
        let (mut sum, mut count) = (0i64, 0i64);
        for result in results.iter().filter(|result| result.at_ms >= hour) {
            match result.outcome {
                Outcome::Up => row.up += 1,
                Outcome::Down { .. } => row.down += 1,
                Outcome::NotRun { .. } => row.not_run += 1,
            }
            if let Some(ms) = result.response_ms {
                row.response_min_ms = Some(row.response_min_ms.map_or(ms, |min| min.min(ms)));
                row.response_max_ms = Some(row.response_max_ms.map_or(ms, |max| max.max(ms)));
                sum += i64::from(ms);
                count += 1;
            }
        }
        self.put_hour(&check.id, &row, sum, count)
    }

    /// Drops what is past retention, then the oldest rows while the file
    /// is over its cap, and gives the freed pages back.
    pub(crate) fn prune(&self, now_ms: i64) -> Result<Pruned> {
        let mut pruned = Pruned {
            results: self.conn.execute(
                "DELETE FROM results WHERE at_ms < ?1",
                [now_ms - RAW_DAYS * DAY_MS],
            )?,
            hours: self.conn.execute(
                "DELETE FROM results_hourly WHERE hour_ms < ?1",
                [now_ms - HOURLY_DAYS * DAY_MS],
            )?,
            incidents: self.conn.execute(
                "DELETE FROM incidents WHERE ended_ms IS NOT NULL AND ended_ms < ?1",
                [now_ms - INCIDENT_DAYS * DAY_MS],
            )?,
            events: self.prune_events(now_ms)?,
            issues: 0,
        };
        let mut rounds = 0;
        while self.used_bytes()? > self.budget_bytes() && rounds < MAX_CAP_ROUNDS {
            rounds += 1;
            if self.drop_oldest_day("results", "at_ms", &mut pruned.results)? {
                continue;
            }
            let events = self.drop_oldest_events(None, false)?;
            pruned.events += events;
            if events > 0 {
                continue;
            }
            let closed = self.drop_oldest_issues(None, None, false)?;
            pruned.issues += closed;
            if closed > 0 || self.drop_oldest_day("results_hourly", "hour_ms", &mut pruned.hours)? {
                continue;
            }
            let gone = self.conn.execute(
                "DELETE FROM incidents WHERE id IN (SELECT id FROM incidents
                 WHERE ended_ms IS NOT NULL ORDER BY id LIMIT 100)",
                [],
            )?;
            pruned.incidents += gone;
            if gone > 0 {
                continue;
            }
            let firsts = self.drop_oldest_events(None, true)?;
            pruned.events += firsts;
            if firsts == 0 {
                break;
            }
        }
        self.compact()?;
        Ok(pruned)
    }

    /// Deletes the oldest day of `table`; false when it is empty.
    fn drop_oldest_day(&self, table: &str, column: &str, count: &mut usize) -> Result<bool> {
        let oldest: Option<i64> =
            self.conn
                .query_row(&format!("SELECT MIN({column}) FROM {table}"), [], |row| {
                    row.get(0)
                })?;
        let Some(oldest) = oldest else {
            return Ok(false);
        };
        *count += self.conn.execute(
            &format!("DELETE FROM {table} WHERE {column} < ?1"),
            [oldest + DAY_MS],
        )?;
        Ok(true)
    }
}
