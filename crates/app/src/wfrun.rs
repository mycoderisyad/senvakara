//! Running a workflow (plan WF, ADR-030, ADR-036): validate and order the
//! graph, record the run, then hand it to the engine (`engine`), which runs
//! one lane per machine through the [`runner::LiveRunner`]: host actions run
//! bundled or user scripts over SSH (`remote`), Android actions reuse the
//! recipe steps (`device`), Wait is done in the runner. A failed action skips
//! what waits for it on success; unrelated branches go on. Every step is
//! recorded in `workflow_steps`, and old runs are pruned after each run.

mod device;
mod engine;
mod event;
mod github;
mod guard;
pub(crate) mod health;
mod host;
mod log;
mod preflight;
mod record;
mod remote;
mod remove;
mod runner;
pub(crate) mod secrets;
mod source;

pub use event::{DryVerdict, RunEvent, RunStatus, StepStatus};
pub(crate) use log::file_name as log_file_name;
pub(crate) use preflight::workflow_preflight;
pub use preflight::PreflightRequest;
pub(crate) use record::plain_name;

use crate::flow::FlowEvent;
use crate::logging;
use crate::sink::Sink;
use crate::state::{db_err, CmdResult};
use crate::workflows::catalog;
use crate::App;
use engine::{Options, DEFAULT_PARALLEL_HOSTS};
use record::{graph_sha256, prune_runs, StepFacts};
use runner::LiveRunner;
use senvakara_adapters_ssh::Secret;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_storage::RunStart;
use senvakara_workflow::{self as workflow, load_graph, plan, Binding, Plan, Workflow};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// What the UI confirmed before a run.
pub struct WorkflowRunRequest {
    pub workflow_id: String,
    /// Sudo password for steps that run as root; asked per run, never stored
    /// here.
    pub sudo: Option<Secret>,
    /// Serial the user saw for each device route in the workflow (ADR-018).
    pub serials: HashMap<String, String>,
}

/// A confirmed Remove of one installed node (ADR-033): its `remove.sh`
/// runs as a one-step run, recorded like any other.
pub struct WorkflowRemoveRequest {
    pub workflow_id: String,
    pub node_id: String,
    /// Sudo password, asked for this removal only.
    pub sudo: Option<Secret>,
}

/// Which part of a workflow a run covers (ADR-036).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunMode {
    /// Every action.
    Full,
    /// Only the read-only checks, reported per step as will change, up to
    /// date, unsupported or unknown; nothing on a host changes.
    DryRun,
    /// This node alone.
    Only(String),
    /// This node and everything that waits for it.
    FromHere(String),
    /// The nodes that failed in the run with this id, and what waits for
    /// them; nodes that succeeded then are left out.
    RetryFailed(String),
}

/// A run the UI confirmed, in any mode.
pub struct RunRequest {
    pub workflow_id: String,
    pub mode: RunMode,
    /// Sudo password for steps that run as root; asked per run.
    pub sudo: Option<Secret>,
    /// Serial the user saw for each device route in the workflow (ADR-018).
    pub serials: HashMap<String, String>,
    /// Most machines working at once; 3 when not given.
    pub max_parallel_hosts: Option<usize>,
}

/// What a finished action reports.
pub(crate) struct Outcome {
    pub detail: String,
    /// `Some(false)`: it was already as wanted and nothing ran.
    pub changed: Option<bool>,
    pub exit_code: Option<i64>,
    /// In a dry run: what the check found.
    pub verdict: Option<DryVerdict>,
}

/// The script that decided a step, as `workflow_steps` records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScriptFacts {
    /// The file (`apply.sh`, `check.sh`, `remove.sh`).
    pub file: String,
    /// `bundled` or `override`.
    pub source: &'static str,
    /// SHA-256 of the exact text sent: settings preamble (no secret values)
    /// and body.
    pub sha256: String,
}

/// Everything one run shares between its steps.
pub(crate) struct RunCtx {
    pub app: Arc<App>,
    pub run_id: String,
    pub sink: Sink<RunEvent>,
    pub cancel: Arc<AtomicBool>,
    /// Turns true once `cancel` is set, for `exec_stream`.
    pub cancel_rx: watch::Receiver<bool>,
    pub sudo: Option<Secret>,
    pub serials: HashMap<String, String>,
    pub graph: Workflow,
    /// Set for a Remove: the node whose `remove.sh` runs instead of an apply.
    pub removing: Option<String>,
    /// A dry run: only the read-only checks run (ADR-036).
    pub dry_run: bool,
    /// The script that decided each step, by ordinal.
    pub scripts: std::sync::Mutex<HashMap<usize, ScriptFacts>>,
    /// Secret values of this run (and the sudo password), masked in every
    /// line the run shows or writes (ADR-033).
    pub masks: std::sync::Mutex<Vec<String>>,
}

impl RunCtx {
    /// A line about the run as a whole, masked. Steps log through their
    /// [`runner::StepCtx`].
    pub fn log(&self, text: impl Into<String>) {
        let text = secrets::apply_masks(&text.into(), &self.masks());
        (self.sink)(RunEvent::Log {
            ordinal: None,
            node_id: None,
            text,
        });
    }

    /// Adds a secret value to mask from now on.
    pub fn mask(&self, value: &str) {
        let mut masks = self.masks.lock().unwrap();
        masks.extend(secrets::mask_parts(value));
        masks.sort_by_key(|m| std::cmp::Reverse(m.len()));
        masks.dedup();
    }

    pub fn masks(&self) -> Vec<String> {
        self.masks.lock().unwrap().clone()
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn title(&self, node_id: &str) -> String {
        self.graph
            .node(node_id)
            .map(|n| {
                if n.title.is_empty() {
                    catalog()
                        .get(&n.module)
                        .map(|m| m.manifest.name.clone())
                        .unwrap_or_else(|| n.module.clone())
                } else {
                    n.title.clone()
                }
            })
            .unwrap_or_else(|| node_id.to_string())
    }
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

/// Refuses a run or Remove of `graph` while a node still has a script from
/// an imported file that the user has not reviewed (ADR-040): nothing of the
/// workflow is sent anywhere then, whatever the mode. `Unauthorized`, which
/// the engine's mapping (`runner::connect_kind`) reads as `Precondition`.
fn refuse_unreviewed(graph: &Workflow) -> CmdResult<()> {
    match workflow::review_first(&workflow::unreviewed_nodes(graph), catalog()) {
        Some(message) => Err(CoreError::new(ErrorCode::Unauthorized, message)),
        None => Ok(()),
    }
}

/// The old step events, for the run tab that reads them.
fn flow_sink(sink: Sink<FlowEvent>) -> Sink<RunEvent> {
    Arc::new(move |event: RunEvent| sink(event.into()))
}

/// Checks and starts a full run; returns its id. Steps, log lines and the
/// final [`FlowEvent::Done`] go to `sink`.
pub(crate) async fn workflow_run(
    app: &Arc<App>,
    req: WorkflowRunRequest,
    sink: Sink<FlowEvent>,
) -> CmdResult<String> {
    let run = RunRequest {
        workflow_id: req.workflow_id,
        mode: RunMode::Full,
        sudo: req.sudo,
        serials: req.serials,
        max_parallel_hosts: None,
    };
    start(app, run, None, flow_sink(sink)).await
}

/// Checks and starts a Remove of one node; returns the run id.
pub(crate) async fn workflow_remove(
    app: &Arc<App>,
    req: WorkflowRemoveRequest,
    sink: Sink<FlowEvent>,
) -> CmdResult<String> {
    let run = RunRequest {
        workflow_id: req.workflow_id,
        mode: RunMode::Full,
        sudo: req.sudo,
        serials: HashMap::new(),
        max_parallel_hosts: None,
    };
    start(app, run, Some(req.node_id), flow_sink(sink)).await
}

/// Checks and starts a run in any mode; returns its id. Typed events go to
/// `sink`.
pub(crate) async fn workflow_execute(
    app: &Arc<App>,
    req: RunRequest,
    sink: Sink<RunEvent>,
) -> CmdResult<String> {
    start(app, req, None, sink).await
}

/// The stored name of a run mode (`RUN_MODES`), and the scheduler's mode.
fn schedule(
    app: &App,
    workflow_id: &str,
    mode: &RunMode,
    plan: &Plan,
) -> CmdResult<(&'static str, workflow::RunMode)> {
    let known = |id: &str| {
        if plan.steps.iter().any(|s| s.id == id) {
            Ok(id.to_string())
        } else {
            Err(invalid("this node is not an action of the workflow"))
        }
    };
    Ok(match mode {
        RunMode::Full => ("full", workflow::RunMode::Full),
        RunMode::DryRun => ("dry_run", workflow::RunMode::DryRun),
        RunMode::Only(id) => ("node", workflow::RunMode::Only(known(id)?)),
        RunMode::FromHere(id) => ("from_here", workflow::RunMode::FromHere(known(id)?)),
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

/// Whether a dry run of `plan` needs the sudo password: only when a step
/// whose `check.sh` would run has to run it as root, as a real run does.
/// Steps a dry run does not check (no `check.sh`, monitors, phones, GitHub,
/// waits) never do.
pub(crate) fn dry_run_needs_root(plan: &Plan, graph: &Workflow) -> bool {
    plan.steps.iter().any(|step| {
        let Some(module) = catalog().get(&step.module) else {
            return false;
        };
        let checks = module.manifest.executor == workflow::Executor::SshScript
            && !module.is_monitor()
            && remote::has_script(graph, &step.id, module, "check.sh");
        step.needs_root && checks
    })
}

async fn start(
    app: &Arc<App>,
    req: RunRequest,
    removing: Option<String>,
    sink: Sink<RunEvent>,
) -> CmdResult<String> {
    let record = app
        .state
        .db
        .lock()
        .unwrap()
        .get_workflow(&req.workflow_id)
        .map_err(|e| db_err("workflow", e))?;
    // The graph as saved holds secret references only (ADR-033).
    let snapshot = record.graph.clone();
    let graph = load_graph(record.graph)
        .map_err(|e| invalid(format!("this workflow could not be read: {e}")))?;
    refuse_unreviewed(&graph)?;
    let plan = plan(&graph, catalog()).map_err(|problems| {
        let first = problems
            .first()
            .map(|p| p.message.clone())
            .unwrap_or_default();
        invalid(format!(
            "{} problem(s) to fix first, starting with: {first}",
            problems.len()
        ))
    })?;
    let plan = match &removing {
        Some(node_id) => remove::plan_for(plan, node_id)?,
        None => plan,
    };
    if plan.steps.is_empty() {
        return Err(invalid("this workflow has no actions to run"));
    }
    let (mode_name, mode) = match &removing {
        Some(_) => ("action", workflow::RunMode::Full),
        None => schedule(app, &record.id, &req.mode, &plan)?,
    };
    let parent = match &req.mode {
        RunMode::RetryFailed(run_id) if removing.is_none() => Some(run_id.as_str()),
        _ => None,
    };
    let dry_run = removing.is_none() && req.mode == RunMode::DryRun;
    let needs_root = if dry_run {
        dry_run_needs_root(&plan, &graph)
    } else {
        plan.needs_root()
    };
    if needs_root && req.sudo.as_ref().is_none_or(|s| s.is_empty()) {
        return Err(CoreError::new(
            ErrorCode::Unauthorized,
            "some steps run as root: enter the sudo password",
        ));
    }
    // A dry run does not reach phones, so it needs no confirmed serial.
    for step in plan.steps.iter().filter(|_| !dry_run) {
        if let Binding::Device { route_id } = &step.target {
            if !req.serials.contains_key(route_id) {
                return Err(CoreError::new(
                    ErrorCode::RouteStale,
                    "a phone in this workflow was not confirmed for this run",
                ));
            }
        }
    }

    let names: Vec<(String, String)> = plan
        .steps
        .iter()
        .map(|s| (s.id.clone(), s.module.clone()))
        .collect();
    let refs: Vec<(&str, &str)> = names
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let summary = serde_json::json!({ "workflow": record.name, "steps": plan.steps.len() });
    let sha = graph_sha256(&snapshot);
    let run_id = app
        .state
        .db
        .lock()
        .unwrap()
        .start_workflow_run(
            &RunStart {
                workflow_id: &record.id,
                mode: mode_name,
                parent_run_id: parent,
                summary: &summary,
                graph_snapshot: Some(&snapshot),
                graph_sha256: Some(&sha),
            },
            &refs,
        )
        .map_err(|e| db_err("run", e))?;
    let cancel = Arc::new(AtomicBool::new(false));
    app.flows.insert(&run_id, cancel.clone());
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let masks = req
        .sudo
        .as_ref()
        .map(|p| secrets::mask_parts(p.as_str()))
        .unwrap_or_default();
    let ctx = Arc::new(RunCtx {
        app: app.clone(),
        run_id: run_id.clone(),
        sink,
        cancel: cancel.clone(),
        cancel_rx,
        sudo: req.sudo,
        serials: req.serials,
        graph,
        removing,
        dry_run,
        scripts: Default::default(),
        masks: std::sync::Mutex::new(masks),
    });
    logging::info(&format!("workflow {} run {run_id} started", record.id));

    // `flow_cancel` sets an AtomicBool; the engine and remote execs wait on a
    // watch channel.
    let done = Arc::new(AtomicBool::new(false));
    app.rt.spawn({
        let (cancel, done) = (cancel.clone(), done.clone());
        async move {
            while !done.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    cancel_tx.send(true).ok();
                    break;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
    });

    let opts = Options {
        max_parallel_hosts: req.max_parallel_hosts.unwrap_or(DEFAULT_PARALLEL_HOSTS),
        titles: plan.steps.iter().map(|s| ctx.title(&s.id)).collect(),
        dry_run,
    };
    app.rt.spawn(async move {
        let started = Instant::now();
        let facts = StepFacts::of(&plan);
        let runner = Arc::new(LiveRunner::new(ctx.clone()));
        let emit = |event: RunEvent| {
            facts.record(&ctx, &event);
            (ctx.sink)(event);
        };
        let cancel_rx = ctx.cancel_rx.clone();
        let (status, message) = engine::execute(runner, &plan, &mode, opts, emit, cancel_rx).await;
        done.store(true, Ordering::Relaxed);
        let mut s = summary;
        s["result"] = serde_json::json!(message);
        s["seconds"] = serde_json::json!(started.elapsed().as_secs());
        let _ = ctx
            .app
            .state
            .db
            .lock()
            .unwrap()
            .finish_run(&ctx.run_id, status.as_str(), &s);
        (ctx.sink)(RunEvent::Done { status, message });
        ctx.app.flows.remove(&ctx.run_id);
        logging::info(&format!(
            "workflow run {} finished: {}",
            ctx.run_id,
            status.as_str()
        ));
        prune_runs(&ctx.app);
    });
    Ok(run_id)
}

#[cfg(test)]
pub(crate) mod tests;
