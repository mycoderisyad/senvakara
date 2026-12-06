//! Reading old workflow runs (WF-PROD-21): the runs of a workflow, one run
//! with every step, and a step's log file in chunks. A log path is built
//! from the run id as stored and a step number that belongs to that run,
//! never from text the caller supplies.

use crate::state::{db_err, CmdResult};
use crate::wfrun::{log_file_name, plain_name, DryVerdict};
use crate::workflows::catalog;
use crate::App;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_storage::{RunRow, StepRow};
use senvakara_workflow::{load_graph, FailureKind, Workflow};
use serde::Serialize;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;

/// Most bytes of a log one call returns.
pub const MAX_LOG_CHUNK: usize = 256 * 1024;
/// Most runs one list returns.
const MAX_RUNS: usize = 500;

/// One run in a list, newest first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub workflow_id: Option<String>,
    /// How it was started: `full`, `dry_run`, `node`, `from_here`, `frame`,
    /// `selection`, `dry_steps` (a dry run of some steps), `retry` or
    /// `action` (a Remove).
    pub mode: String,
    /// `running`, `succeeded`, `failed` or `cancelled`.
    pub status: String,
    /// The run this one retried.
    pub parent_run_id: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
    /// The closing sentence ("3 steps done", "2 would change, 5 up to date").
    pub message: Option<String>,
    pub seconds: Option<u64>,
    /// Number of steps in its plan.
    pub steps: Option<u64>,
    pub graph_sha256: Option<String>,
}

/// One step of a run as it was recorded.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunStepView {
    /// Position in the run's plan; names the step's log.
    pub ordinal: usize,
    pub node_id: Option<String>,
    /// The node's title in the graph that ran, else its module's name.
    pub name: String,
    pub module_id: String,
    pub module_version: Option<i64>,
    pub host_id: Option<String>,
    /// `pending`, `running`, `succeeded`, `failed`, `skipped` or `cancelled`.
    pub status: String,
    /// The last attempt, from 1; 0 for a step that never started.
    pub attempt: u32,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub exit_code: Option<i64>,
    pub changed: Option<bool>,
    pub failure_kind: Option<FailureKind>,
    /// In a dry run: what the check found.
    pub verdict: Option<DryVerdict>,
    pub detail: Option<String>,
    /// `base` (variants come with ADR-035).
    pub script_variant: Option<String>,
    /// `bundled` or `override`.
    pub script_source: Option<String>,
    /// SHA-256 of the script text sent, secrets left out.
    pub script_sha256: Option<String>,
    /// Size of the step's log file, `None` when it wrote none.
    pub log_bytes: Option<u64>,
}

/// One run with all of its steps in plan order.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunDetailView {
    pub run: RunSummary,
    pub steps: Vec<RunStepView>,
}

/// A piece of a step's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogChunk {
    /// The text, already masked when it was written. Never ends inside a
    /// character unless the file does.
    pub text: String,
    /// Where the next call continues.
    pub next_offset: u64,
    /// Nothing is left after `next_offset` (for now: a running step may
    /// still add to it).
    pub eof: bool,
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

fn summary(row: RunRow) -> RunSummary {
    let number = |key: &str| row.summary.get(key).and_then(serde_json::Value::as_u64);
    RunSummary {
        message: row
            .summary
            .get("result")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        seconds: number("seconds"),
        steps: number("steps"),
        id: row.id,
        workflow_id: row.workflow_id,
        mode: row.mode,
        status: row.status,
        parent_run_id: row.parent_run_id,
        created_at: row.created_at,
        finished_at: row.finished_at,
        graph_sha256: row.graph_sha256,
    }
}

/// The name a step is shown under: its title in `graph`, else the name of
/// its module, else the module id.
fn step_name(graph: Option<&Workflow>, node_id: Option<&str>, module_id: &str) -> String {
    let title = graph
        .zip(node_id)
        .and_then(|(g, id)| g.node(id))
        .map(|n| n.title.trim().to_string())
        .filter(|t| !t.is_empty());
    title.unwrap_or_else(|| {
        catalog()
            .get(module_id)
            .map_or_else(|| module_id.to_string(), |m| m.manifest.name.clone())
    })
}

fn step_view(row: StepRow, graph: Option<&Workflow>, log_bytes: Option<u64>) -> RunStepView {
    let text = |key: &str| row.result.get(key).and_then(|v| v.as_str());
    RunStepView {
        ordinal: usize::try_from(row.ordinal).unwrap_or_default(),
        name: step_name(graph, row.node_id.as_deref(), &row.action_kind),
        verdict: text("verdict").and_then(DryVerdict::parse),
        detail: text("detail").map(str::to_string),
        failure_kind: row
            .failure_kind
            .as_deref()
            .and_then(|k| serde_json::from_value(serde_json::json!(k)).ok()),
        attempt: u32::try_from(row.attempt).unwrap_or_default(),
        node_id: row.node_id,
        module_id: row.action_kind,
        module_version: row.module_version,
        host_id: row.host_id,
        status: row.status,
        started_at: row.started_at,
        finished_at: row.finished_at,
        duration_ms: row.duration_ms,
        exit_code: row.exit_code,
        changed: row.changed,
        script_variant: row.script_variant,
        script_source: row.script_source,
        script_sha256: row.script_sha256,
        log_bytes,
    }
}

impl App {
    /// The newest runs of a workflow, newest first, at most `limit` (1 to
    /// 500).
    pub fn workflow_runs(&self, workflow_id: &str, limit: usize) -> CmdResult<Vec<RunSummary>> {
        let rows = self
            .state
            .db
            .lock()
            .unwrap()
            .list_workflow_runs(workflow_id, limit.clamp(1, MAX_RUNS))
            .map_err(|e| db_err("runs", e))?;
        Ok(rows.into_iter().map(summary).collect())
    }

    /// One run with every step in plan order. Fails with `InvalidInput` when
    /// the run does not exist.
    pub fn workflow_run_detail(&self, run_id: &str) -> CmdResult<RunDetailView> {
        let detail = self
            .state
            .db
            .lock()
            .unwrap()
            .get_run_detail(run_id)
            .map_err(|e| db_err("run", e))?;
        let graph = detail.graph_snapshot.and_then(|g| load_graph(g).ok());
        let folder = self.run_folder(&detail.run.id);
        let steps = detail
            .steps
            .into_iter()
            .map(|row| {
                let size = folder.as_ref().and_then(|dir| {
                    let ordinal = usize::try_from(row.ordinal).ok()?;
                    std::fs::metadata(dir.join(log_file_name(ordinal)))
                        .ok()
                        .map(|m| m.len())
                });
                step_view(row, graph.as_ref(), size)
            })
            .collect();
        Ok(RunDetailView {
            run: summary(detail.run),
            steps,
        })
    }

    /// Up to `max_bytes` (at most 256 KiB) of the log of step `ordinal` of
    /// run `run_id`, from byte `offset`. A step that wrote no log gives an
    /// empty chunk at its end. Fails with `InvalidInput` when the run or the
    /// step does not exist.
    pub async fn workflow_run_log(
        self: &Arc<Self>,
        run_id: String,
        ordinal: usize,
        offset: u64,
        max_bytes: usize,
    ) -> CmdResult<LogChunk> {
        let detail = self
            .state
            .db
            .lock()
            .unwrap()
            .get_run_detail(&run_id)
            .map_err(|e| db_err("run", e))?;
        if !detail
            .steps
            .iter()
            .any(|s| usize::try_from(s.ordinal).ok() == Some(ordinal))
        {
            return Err(invalid("that run has no such step"));
        }
        let Some(dir) = self.run_folder(&detail.run.id) else {
            return Err(invalid("that run has no log folder"));
        };
        let path = dir.join(log_file_name(ordinal));
        let max = max_bytes.clamp(1, MAX_LOG_CHUNK);
        self.blocking(move || read_chunk(&path, offset, max)).await
    }

    /// The log folder of a run, from its stored id; `None` for an id that
    /// is not a plain folder name.
    fn run_folder(&self, run_id: &str) -> Option<PathBuf> {
        plain_name(run_id).then(|| self.paths.data_dir.join("runs").join(run_id))
    }
}

/// Reads at most `max` bytes of `path` from `offset`, ending on a character
/// boundary unless the file ends there.
fn read_chunk(path: &std::path::Path, offset: u64, max: usize) -> CmdResult<LogChunk> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LogChunk {
                text: String::new(),
                next_offset: 0,
                eof: true,
            })
        }
        Err(e) => return Err(crate::state::to_core("open a step log", e.into())),
    };
    let read_err = |e: std::io::Error| crate::state::to_core("read a step log", e.into());
    let len = file.metadata().map_err(read_err)?.len();
    let start = offset.min(len);
    file.seek(SeekFrom::Start(start)).map_err(read_err)?;
    let mut bytes = Vec::with_capacity(max.min(usize::try_from(len - start).unwrap_or(max)));
    file.take(max as u64)
        .read_to_end(&mut bytes)
        .map_err(read_err)?;
    let mut end = start + bytes.len() as u64;
    if end < len {
        if let Err(e) = std::str::from_utf8(&bytes) {
            // A character cut at the end of the chunk comes with the next one.
            if e.error_len().is_none() && e.valid_up_to() > 0 {
                bytes.truncate(e.valid_up_to());
                end = start + bytes.len() as u64;
            }
        }
    }
    Ok(LogChunk {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        next_offset: end,
        eof: end >= len,
    })
}

#[cfg(test)]
mod tests;
