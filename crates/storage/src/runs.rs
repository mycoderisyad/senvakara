//! Writing run history v2 (schema v9): how a run was started, what graph it
//! ran, and how each step ended. The older `create_workflow_run`, `set_step`
//! and `set_step_outcome` in `workflows.rs` keep working beside these.

use crate::graphs::MAX_GRAPH_JSON_LEN;
use crate::{new_id, Db, Result, StorageError};
use rusqlite::params;

/// How a run was started.
pub const RUN_MODES: &[&str] = &[
    "full",
    "dry_run",
    "node",
    "from_here",
    "frame",
    "selection",
    // A dry run of some steps: one node, a frame's or a selection.
    "dry_steps",
    "retry",
    "action",
];
/// Which script of a module ran: the plain one or a package-manager variant.
pub const SCRIPT_VARIANTS: &[&str] = &["base", "apt", "dnf"];
pub const SCRIPT_SOURCES: &[&str] = &["bundled", "override"];

/// Start of a workflow run with the v2 fields.
#[derive(Debug, Clone)]
pub struct RunStart<'a> {
    pub workflow_id: &'a str,
    /// One of [`RUN_MODES`].
    pub mode: &'a str,
    /// The run this one retries or continues.
    pub parent_run_id: Option<&'a str>,
    pub summary: &'a serde_json::Value,
    /// The graph as it ran: node ids and references only, never secret values.
    pub graph_snapshot: Option<&'a serde_json::Value>,
    /// SHA-256 of the graph, lowercase hex.
    pub graph_sha256: Option<&'a str>,
}

/// How a step ended, beyond status and exit code.
#[derive(Debug, Clone)]
pub struct StepOutcome<'a> {
    /// Number of the last attempt, starting at 1.
    pub attempt: u32,
    pub failure_kind: Option<&'a str>,
    pub duration_ms: Option<i64>,
    pub host_id: Option<&'a str>,
    pub module_version: Option<i64>,
    /// One of [`SCRIPT_VARIANTS`].
    pub script_variant: Option<&'a str>,
    /// One of [`SCRIPT_SOURCES`].
    pub script_source: Option<&'a str>,
    /// SHA-256 of the script that ran, lowercase hex.
    pub script_sha256: Option<&'a str>,
}

pub(crate) fn one_of(what: &str, value: &str, allowed: &[&str]) -> Result<()> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(StorageError::Invalid(format!("unknown {what} {value}")))
    }
}

pub(crate) fn sha256_hex(what: &str, value: Option<&str>) -> Result<()> {
    match value {
        Some(v) if v.len() != 64 || !v.bytes().all(|b| b.is_ascii_hexdigit()) => Err(
            StorageError::Invalid(format!("{what} must be 64 hexadecimal characters")),
        ),
        _ => Ok(()),
    }
}

impl Db {
    /// Starts a run of a saved workflow with one `pending` step per node, in
    /// plan order, given as (node id, module id).
    pub fn start_workflow_run(
        &mut self,
        start: &RunStart<'_>,
        steps: &[(&str, &str)],
    ) -> Result<String> {
        one_of("run mode", start.mode, RUN_MODES)?;
        sha256_hex("the graph hash", start.graph_sha256)?;
        let snapshot = start.graph_snapshot.map(|g| g.to_string());
        if snapshot
            .as_ref()
            .is_some_and(|s| s.len() > MAX_GRAPH_JSON_LEN)
        {
            return Err(StorageError::Invalid(
                "the graph snapshot is too large to store".into(),
            ));
        }
        let id = new_id("run");
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO workflow_runs(id, workflow_id, status, summary_json, mode, parent_run_id, \
             graph_snapshot_json, graph_sha256) VALUES(?1, ?2, 'running', ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                start.workflow_id,
                start.summary.to_string(),
                start.mode,
                start.parent_run_id,
                snapshot,
                start.graph_sha256
            ],
        )?;
        for (i, (node, module)) in steps.iter().enumerate() {
            tx.execute(
                "INSERT INTO workflow_steps(id, run_id, ordinal, action_kind, status, node_id) \
                 VALUES(?1, ?2, ?3, ?4, 'pending', ?5)",
                params![new_id("step"), id, i as i64, module, node],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Records the attempt, failure class, timing and script of a step. It
    /// leaves status, result, exit code and `changed` to `set_step` and
    /// `set_step_outcome`.
    pub fn record_step_outcome(
        &self,
        run_id: &str,
        ordinal: usize,
        outcome: &StepOutcome<'_>,
    ) -> Result<()> {
        if outcome.attempt == 0 {
            return Err(StorageError::Invalid("an attempt starts at 1".into()));
        }
        if let Some(v) = outcome.script_variant {
            one_of("script variant", v, SCRIPT_VARIANTS)?;
        }
        if let Some(s) = outcome.script_source {
            one_of("script source", s, SCRIPT_SOURCES)?;
        }
        sha256_hex("the script hash", outcome.script_sha256)?;
        let n = self.conn.execute(
            "UPDATE workflow_steps SET attempt=?3, failure_kind=?4, duration_ms=?5, host_id=?6, \
             module_version=?7, script_variant=?8, script_source=?9, script_sha256=?10 \
             WHERE run_id=?1 AND ordinal=?2",
            params![
                run_id,
                ordinal as i64,
                outcome.attempt,
                outcome.failure_kind,
                outcome.duration_ms,
                outcome.host_id,
                outcome.module_version,
                outcome.script_variant,
                outcome.script_source,
                outcome.script_sha256
            ],
        )?;
        if n == 0 {
            return Err(StorageError::NotFound(format!(
                "step {ordinal} of run {run_id}"
            )));
        }
        Ok(())
    }

    /// Nodes whose step failed in a run, in plan order (for retry).
    pub fn failed_node_ids(&self, run_id: &str) -> Result<Vec<String>> {
        self.node_ids_with_status(run_id, "failed")
    }

    /// Nodes whose step succeeded in a run, in plan order (for retry).
    pub fn succeeded_node_ids(&self, run_id: &str) -> Result<Vec<String>> {
        self.node_ids_with_status(run_id, "succeeded")
    }

    fn node_ids_with_status(&self, run_id: &str, status: &str) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "SELECT node_id FROM workflow_steps WHERE run_id=?1 AND status=?2 \
             AND node_id IS NOT NULL ORDER BY ordinal",
        )?;
        let ids = st
            .query_map(params![run_id, status], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }
}

#[cfg(test)]
mod tests;
