//! Reading run history v2 (schema v9): the runs of one workflow and the
//! detail of one run with every column of its steps. The older `list_runs`
//! stays as it was.

use crate::{Db, Result, StorageError};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

/// A run row. The graph snapshot is left out of lists; `RunDetail` has it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunRow {
    pub id: String,
    pub workflow_id: Option<String>,
    pub recipe_id: Option<String>,
    pub status: String,
    pub mode: String,
    pub parent_run_id: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
    pub summary: serde_json::Value,
    pub graph_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepRow {
    pub id: String,
    pub ordinal: i64,
    pub action_kind: String,
    pub status: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub result: serde_json::Value,
    pub node_id: Option<String>,
    pub exit_code: Option<i64>,
    pub changed: Option<bool>,
    pub attempt: i64,
    pub failure_kind: Option<String>,
    pub duration_ms: Option<i64>,
    pub host_id: Option<String>,
    pub module_version: Option<i64>,
    pub script_variant: Option<String>,
    pub script_source: Option<String>,
    pub script_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunDetail {
    pub run: RunRow,
    /// The graph as it ran; `None` for runs from before schema v9.
    pub graph_snapshot: Option<serde_json::Value>,
    pub steps: Vec<StepRow>,
}

const RUN_COLUMNS: &str = "id, workflow_id, recipe_id, status, mode, parent_run_id, created_at, \
     finished_at, summary_json, graph_sha256";

fn json_or_null(text: Option<String>) -> serde_json::Value {
    text.and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(serde_json::Value::Null)
}

fn run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
    Ok(RunRow {
        id: r.get(0)?,
        workflow_id: r.get(1)?,
        recipe_id: r.get(2)?,
        status: r.get(3)?,
        mode: r.get(4)?,
        parent_run_id: r.get(5)?,
        created_at: r.get(6)?,
        finished_at: r.get(7)?,
        summary: json_or_null(r.get(8)?),
        graph_sha256: r.get(9)?,
    })
}

fn step_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StepRow> {
    Ok(StepRow {
        id: r.get(0)?,
        ordinal: r.get(1)?,
        action_kind: r.get(2)?,
        status: r.get(3)?,
        started_at: r.get(4)?,
        finished_at: r.get(5)?,
        result: json_or_null(r.get(6)?),
        node_id: r.get(7)?,
        exit_code: r.get(8)?,
        changed: r.get(9)?,
        attempt: r.get(10)?,
        failure_kind: r.get(11)?,
        duration_ms: r.get(12)?,
        host_id: r.get(13)?,
        module_version: r.get(14)?,
        script_variant: r.get(15)?,
        script_source: r.get(16)?,
        script_sha256: r.get(17)?,
    })
}

impl Db {
    /// The newest runs of one workflow, newest first.
    pub fn list_workflow_runs(&self, workflow_id: &str, limit: usize) -> Result<Vec<RunRow>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM workflow_runs WHERE workflow_id=?1 \
             ORDER BY created_at DESC, rowid DESC LIMIT ?2"
        ))?;
        let rows = st
            .query_map(params![workflow_id, limit as i64], run_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// One run with its graph snapshot and all of its steps in plan order.
    pub fn get_run_detail(&self, run_id: &str) -> Result<RunDetail> {
        let (run, snapshot) = self
            .conn
            .query_row(
                &format!(
                    "SELECT {RUN_COLUMNS}, graph_snapshot_json FROM workflow_runs WHERE id=?1"
                ),
                [run_id],
                |r| Ok((run_row(r)?, r.get::<_, Option<String>>(10)?)),
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound(format!("run {run_id}")))?;
        let mut st = self.conn.prepare(
            "SELECT id, ordinal, action_kind, status, started_at, finished_at, safe_result_json, \
             node_id, exit_code, changed, attempt, failure_kind, duration_ms, host_id, \
             module_version, script_variant, script_source, script_sha256 \
             FROM workflow_steps WHERE run_id=?1 ORDER BY ordinal",
        )?;
        let steps = st
            .query_map([run_id], step_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let graph_snapshot = Some(json_or_null(snapshot)).filter(|g| !g.is_null());
        Ok(RunDetail {
            run,
            graph_snapshot,
            steps,
        })
    }
}
