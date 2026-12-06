//! The stored name and the scheduler's mode of each run mode (ADR-036).

use super::{invalid, RunMode};
use crate::state::{db_err, CmdResult};
use crate::App;
use senvakara_workflow::{self as workflow, Plan};
use std::collections::BTreeSet;

/// The stored name of a run mode (`RUN_MODES`), and the scheduler's mode.
pub(super) fn schedule(
    app: &App,
    workflow_id: &str,
    mode: &RunMode,
    plan: &Plan,
) -> CmdResult<(&'static str, workflow::RunMode)> {
    let step = |id: &str| plan.steps.iter().any(|s| s.id == id);
    let known = |id: &str| {
        if step(id) {
            Ok(id.to_string())
        } else {
            Err(invalid("this node is not an action of the workflow"))
        }
    };
    // The steps among `nodes`; refused with `none` when there are none. A
    // dry run of them differs only in what the engine runs per step.
    let steps = |nodes: &[String], none: &str| {
        let set: BTreeSet<String> = nodes.iter().filter(|id| step(id)).cloned().collect();
        if set.is_empty() {
            Err(invalid(none))
        } else {
            Ok(workflow::RunMode::Steps(set))
        }
    };
    Ok(match mode {
        RunMode::Full => ("full", workflow::RunMode::Full),
        RunMode::DryRun => ("dry_run", workflow::RunMode::DryRun),
        RunMode::Only(id) => ("node", workflow::RunMode::Only(known(id)?)),
        RunMode::FromHere(id) => ("from_here", workflow::RunMode::FromHere(known(id)?)),
        RunMode::Frame(nodes) => (
            "frame",
            steps(nodes, "this frame holds no action of the workflow")?,
        ),
        RunMode::Selection(nodes) => (
            "selection",
            steps(
                nodes,
                "none of the selected nodes is an action of the workflow",
            )?,
        ),
        RunMode::DryRunSteps(nodes) => (
            "dry_steps",
            steps(nodes, "none of these nodes is an action of the workflow")?,
        ),
        RunMode::RetryFailed(run_id) => ("retry", retry_failed(app, workflow_id, run_id)?),
    })
}

/// The mode that runs again what failed in `run_id`, a run of `workflow_id`.
fn retry_failed(app: &App, workflow_id: &str, run_id: &str) -> CmdResult<workflow::RunMode> {
    let db = app.state.db.lock().unwrap();
    let earlier = db.get_run_detail(run_id).map_err(|e| db_err("run", e))?;
    if earlier.run.workflow_id.as_deref() != Some(workflow_id) {
        return Err(invalid("that run belongs to another workflow"));
    }
    let failed: BTreeSet<String> = db
        .failed_node_ids(run_id)
        .map_err(|e| db_err("run", e))?
        .into_iter()
        .collect();
    if failed.is_empty() {
        return Err(invalid("that run has no failed steps to run again"));
    }
    let done = db
        .succeeded_node_ids(run_id)
        .map_err(|e| db_err("run", e))?
        .into_iter()
        .collect();
    Ok(workflow::RunMode::RetryFailed { failed, done })
}
