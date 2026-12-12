//! Stored results, hourly roll-ups, incidents and maintenance windows.

use rusqlite::{params, OptionalExtension, Row};
use senvakara_monitor_core::protocol::{HourRow, IncidentRow, MaintenanceEntry};
use senvakara_monitor_core::uptime::{
    Availability, CheckResult, Incident, MaintenanceWindow, Outcome,
};

use super::checks::{json_error, to_json};
use super::{HubStore, Result};

const INCIDENT_COLUMNS: &str = "id, check_id, started_ms, ended_ms, cause, failed_checks";
const HOUR_COLUMNS: &str = "hour_ms, up, down, not_run, rt_min, rt_max, rt_sum, rt_count, \
     up_ms, down_ms, no_data_ms, maintenance_ms";

fn incident_row(row: &Row<'_>) -> rusqlite::Result<IncidentRow> {
    Ok(IncidentRow {
        id: row.get(0)?,
        check_id: row.get(1)?,
        started_ms: row.get(2)?,
        ended_ms: row.get(3)?,
        cause: row.get(4)?,
        failed_checks: row.get(5)?,
    })
}

fn result_row(row: &Row<'_>) -> rusqlite::Result<CheckResult> {
    let reason = row.get::<_, Option<String>>(3)?.unwrap_or_default();
    Ok(CheckResult {
        at_ms: row.get(0)?,
        outcome: match row.get::<_, i64>(1)? {
            0 => Outcome::Up,
            1 => Outcome::Down { reason },
            _ => Outcome::NotRun { reason },
        },
        response_ms: row.get(2)?,
    })
}

fn hour_row(row: &Row<'_>) -> rusqlite::Result<HourRow> {
    let sum: i64 = row.get(6)?;
    let count: i64 = row.get(7)?;
    Ok(HourRow {
        hour_ms: row.get(0)?,
        up: row.get(1)?,
        down: row.get(2)?,
        not_run: row.get(3)?,
        response_min_ms: row.get(4)?,
        response_max_ms: row.get(5)?,
        response_mean_ms: (count > 0).then(|| sum as f64 / count as f64),
        availability: Availability {
            up_ms: row.get(8)?,
            down_ms: row.get(9)?,
            no_data_ms: row.get(10)?,
            maintenance_ms: row.get(11)?,
        },
    })
}

impl HubStore {
    /// Stores an incident the status window opened.
    pub(crate) fn insert_incident(
        &self,
        check_id: &str,
        incident: &Incident,
    ) -> Result<IncidentRow> {
        self.conn.execute(
            "INSERT INTO incidents (check_id, started_ms, ended_ms, cause, failed_checks)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                check_id,
                incident.started_ms,
                incident.ended_ms,
                incident.cause,
                incident.failed_checks
            ],
        )?;
        Ok(IncidentRow {
            id: self.conn.last_insert_rowid(),
            check_id: check_id.to_owned(),
            started_ms: incident.started_ms,
            ended_ms: incident.ended_ms,
            cause: incident.cause.clone(),
            failed_checks: incident.failed_checks,
        })
    }

    /// Closes the open incident of `check_id`; `None` when no row is open
    /// (it was pruned for size).
    pub(crate) fn close_incident(
        &self,
        check_id: &str,
        incident: &Incident,
    ) -> Result<Option<IncidentRow>> {
        let Some(mut row) = self.open_incident(check_id)? else {
            return Ok(None);
        };
        self.conn.execute(
            "UPDATE incidents SET ended_ms = ?2, failed_checks = ?3 WHERE id = ?1",
            params![row.id, incident.ended_ms, incident.failed_checks],
        )?;
        row.ended_ms = incident.ended_ms;
        row.failed_checks = incident.failed_checks;
        Ok(Some(row))
    }

    pub(crate) fn open_incident(&self, check_id: &str) -> Result<Option<IncidentRow>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {INCIDENT_COLUMNS} FROM incidents
             WHERE check_id = ?1 AND ended_ms IS NULL ORDER BY id DESC LIMIT 1"
        ))?;
        Ok(stmt.query_row([check_id], incident_row).optional()?)
    }

    /// Incidents newest first, below `before_id`.
    pub(crate) fn incidents(
        &self,
        check_id: Option<&str>,
        before_id: Option<i64>,
        limit: u32,
    ) -> Result<Vec<IncidentRow>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {INCIDENT_COLUMNS} FROM incidents
             WHERE (?1 IS NULL OR check_id = ?1) AND id < ?2
             ORDER BY id DESC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(
            params![check_id, before_id.unwrap_or(i64::MAX), limit],
            incident_row,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every maintenance window, in the order they were put.
    pub(crate) fn maintenance(&self) -> Result<Vec<MaintenanceEntry>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT check_id, spec, label FROM maintenance ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, String>(1)?,
                row.get(2)?,
            ))
        })?;
        let mut entries = Vec::new();
        for row in rows {
            let (check_id, spec, label) = row?;
            let window =
                serde_json::from_str(&spec).map_err(|_| json_error("maintenance window"))?;
            entries.push(MaintenanceEntry {
                check_id,
                window,
                label,
            });
        }
        Ok(entries)
    }

    /// The windows that mute `check_id`: its own and those for every check.
    pub(crate) fn maintenance_for(&self, check_id: &str) -> Result<Vec<MaintenanceWindow>> {
        Ok(self
            .maintenance()?
            .into_iter()
            .filter(|entry| entry.check_id.as_deref().is_none_or(|id| id == check_id))
            .map(|entry| entry.window)
            .collect())
    }

    /// Replaces every maintenance window. Each `check_id` must name a
    /// stored check (the foreign key refuses it otherwise).
    pub(crate) fn put_maintenance(&mut self, entries: &[MaintenanceEntry]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM maintenance", [])?;
        for entry in entries {
            tx.execute(
                "INSERT INTO maintenance (check_id, spec, label) VALUES (?1, ?2, ?3)",
                params![entry.check_id, to_json(&entry.window), entry.label],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Up to `limit` results of `check_id` in `[from_ms, to_ms)`, oldest
    /// first.
    pub(crate) fn results(
        &self,
        check_id: &str,
        from_ms: i64,
        to_ms: i64,
        limit: u32,
    ) -> Result<Vec<CheckResult>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT at_ms, outcome, response_ms, reason FROM results
             WHERE check_id = ?1 AND at_ms >= ?2 AND at_ms < ?3
             ORDER BY at_ms LIMIT ?4",
        )?;
        let rows = stmt.query_map(params![check_id, from_ms, to_ms, limit], result_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Outcomes and response times in `[from_ms, to_ms)` without the
    /// reasons, for counting.
    pub(crate) fn outcomes(
        &self,
        check_id: &str,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<CheckResult>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT at_ms, outcome, response_ms, NULL FROM results
             WHERE check_id = ?1 AND at_ms >= ?2 AND at_ms < ?3 ORDER BY at_ms",
        )?;
        let rows = stmt.query_map(params![check_id, from_ms, to_ms], result_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn last_result(&self, check_id: &str) -> Result<Option<CheckResult>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT at_ms, outcome, response_ms, reason FROM results
             WHERE check_id = ?1 ORDER BY at_ms DESC LIMIT 1",
        )?;
        Ok(stmt.query_row([check_id], result_row).optional()?)
    }

    /// Up to `limit` hours of `check_id` starting in `[from_ms, to_ms)`.
    pub(crate) fn hours(
        &self,
        check_id: &str,
        from_ms: i64,
        to_ms: i64,
        limit: u32,
    ) -> Result<Vec<HourRow>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {HOUR_COLUMNS} FROM results_hourly
             WHERE check_id = ?1 AND hour_ms >= ?2 AND hour_ms < ?3
             ORDER BY hour_ms LIMIT ?4"
        ))?;
        let rows = stmt.query_map(params![check_id, from_ms, to_ms, limit], hour_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The summed availability of the stored hours in `[from_ms, to_ms)`
    /// and how many hours were stored.
    pub(crate) fn hours_sum(
        &self,
        check_id: &str,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<(Availability, u64)> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(SUM(up_ms), 0), COALESCE(SUM(down_ms), 0),
                    COALESCE(SUM(no_data_ms), 0), COALESCE(SUM(maintenance_ms), 0),
                    COUNT(*)
             FROM results_hourly WHERE check_id = ?1 AND hour_ms >= ?2 AND hour_ms < ?3",
            params![check_id, from_ms, to_ms],
            |row| {
                Ok((
                    Availability {
                        up_ms: row.get(0)?,
                        down_ms: row.get(1)?,
                        no_data_ms: row.get(2)?,
                        maintenance_ms: row.get(3)?,
                    },
                    row.get::<_, i64>(4)?.max(0) as u64,
                ))
            },
        )?)
    }

    /// Stores the roll-up of one hour.
    pub(crate) fn put_hour(
        &self,
        check_id: &str,
        row: &HourRow,
        rt_sum: i64,
        rt_count: i64,
    ) -> Result<()> {
        self.conn.execute(
            &format!(
                "INSERT OR REPLACE INTO results_hourly (check_id, {HOUR_COLUMNS})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"
            ),
            params![
                check_id,
                row.hour_ms,
                row.up,
                row.down,
                row.not_run,
                row.response_min_ms,
                row.response_max_ms,
                rt_sum,
                rt_count,
                row.availability.up_ms,
                row.availability.down_ms,
                row.availability.no_data_ms,
                row.availability.maintenance_ms,
            ],
        )?;
        Ok(())
    }
}
