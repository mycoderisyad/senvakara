//! Node actions (ADR-038): Start, Stop and Restart of the service a node
//! installed, Test of its health, and Install (the node alone). Start, Stop
//! and Restart run one of two fixed, reviewed scripts as root, with the unit
//! (or the app folder and compose project) as separate arguments checked
//! here and again in the script, never put into shell text. Each action is
//! a one-step run of mode `action`, recorded and reported like any run.

use super::host::check_os;
use super::remote::{check_sudo, prepare, run_fixed, Hosts};
use super::runner::{Failure, StepCtx, StepResult};
use super::{start, Outcome, RunMode, RunRequest};
use crate::sink::Sink;
use crate::state::CmdResult;
use crate::workflows::catalog;
use crate::App;
use senvakara_adapters_ssh::Secret;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::{
    self as workflow, valid_unit, Binding, CheckedNode, FailureKind, HealthState, NodeAction,
    PackageManager, Plan, Service, ServiceKind, Workflow, SERVICE_TEST_WAIT_SECS,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Longest a Start, Stop or Restart may take.
pub(super) const ACTION_SECS: u64 = 120;

/// Starts, stops or restarts a systemd unit. `$1` pidfile, `$2` action,
/// `$3` unit. Reviewed text, not built from input (ADR-030).
pub(super) const SYSTEMD_ACTION: &str = r#"echo $$ > "$1" || exit 97
exec </dev/null
set -eu
verb=$2 unit=$3
case $verb in start | stop | restart) ;; *) echo "bad action" >&2; exit 2 ;; esac
case $unit in '' | -* | *[!A-Za-z0-9:_.@-]*) echo "bad unit name" >&2; exit 2 ;; esac
command -v systemctl >/dev/null || { echo "systemctl is missing" >&2; exit 3; }
systemctl "$verb" -- "$unit"
echo "systemctl $verb $unit finished."
"#;

/// Starts, stops or restarts the containers of a bundled Docker app. `$1`
/// pidfile, `$2` action, `$3` app folder, `$4` compose project. Reviewed
/// text, not built from input (ADR-030).
pub(super) const COMPOSE_ACTION: &str = r#"echo $$ > "$1" || exit 97
exec </dev/null
set -eu
verb=$2 dir=$3 project=$4
case $verb in start | stop | restart) ;; *) echo "bad action" >&2; exit 2 ;; esac
case $dir in /opt/senvakara/apps/*) ;; *) echo "bad app folder" >&2; exit 2 ;; esac
name=${dir#/opt/senvakara/apps/}
case $name in '' | -* | *[!a-z0-9_-]*) echo "bad app folder" >&2; exit 2 ;; esac
case $project in '' | -* | *[!a-z0-9_-]*) echo "bad project name" >&2; exit 2 ;; esac
if [ ! -f "$dir/compose.yml" ]; then echo "$dir/compose.yml is missing: install the app first." >&2; exit 4; fi
docker compose version >/dev/null 2>&1 || { echo "Docker with the compose plugin is not installed." >&2; exit 3; }
if [ -f "$dir/.env" ]; then
  docker compose --project-name "$project" -f "$dir/compose.yml" --env-file "$dir/.env" "$verb"
else
  docker compose --project-name "$project" -f "$dir/compose.yml" "$verb"
fi
echo "docker compose $verb finished for $project."
"#;

/// A node action the user asked for.
pub struct NodeActionRequest {
    pub workflow_id: String,
    pub node_id: String,
    pub action: NodeAction,
    /// The user confirmed it; Install, Stop and Restart are refused without.
    pub confirmed: bool,
    /// Sudo password for this host; the cached one is used when `None`.
    pub sudo: Option<Secret>,
}

/// A run that is not an apply of the plan.
pub(crate) enum Op {
    /// The node's `remove.sh` (ADR-033).
    Remove(String),
    /// A node action on the node (ADR-038).
    Service(String, NodeAction),
}

/// The fixed script and its arguments for `action` on `service` on a host
/// with `pkg`. Every value is checked first; nothing is built from it.
pub(super) fn service_args(
    service: &Service,
    action: NodeAction,
    pkg: Option<PackageManager>,
) -> Result<(&'static str, Vec<String>), String> {
    let verb = match action {
        NodeAction::Start => "start",
        NodeAction::Stop => "stop",
        NodeAction::Restart => "restart",
        _ => return Err("this action does not control a service".into()),
    };
    match service.kind {
        ServiceKind::Systemd => {
            let unit = service
                .unit_for(pkg)
                .filter(|u| valid_unit(u))
                .ok_or("the service names no valid systemd unit")?;
            Ok((SYSTEMD_ACTION, vec![verb.into(), unit.into()]))
        }
        ServiceKind::Compose => {
            let dir = service
                .dir
                .as_deref()
                .filter(|d| valid_dir(d))
                .ok_or("the service names no valid app folder")?;
            let project = service
                .project
                .as_deref()
                .filter(|p| valid_name(p))
                .ok_or("the service names no valid compose project")?;
            Ok((
                COMPOSE_ACTION,
                vec![verb.into(), dir.into(), project.into()],
            ))
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
}

fn valid_dir(dir: &str) -> bool {
    dir.strip_prefix(workflow::APPS_DIR).is_some_and(valid_name)
}

/// Refuses an action on `node_id` while it has a script from an imported
/// file that the user has not reviewed (ADR-040).
pub(super) fn refuse_unreviewed_node(graph: &Workflow, node_id: &str) -> CmdResult<()> {
    let Some(node) = graph.node(node_id).filter(|n| workflow::awaits_review(n)) else {
        return Ok(());
    };
    let message = workflow::review_first(&[node], catalog()).unwrap_or_default();
    Err(CoreError::new(ErrorCode::Unauthorized, message))
}

/// The run plan of a node action: only `node_id`, which must be a host
/// action whose module has what `action` needs.
pub(super) fn plan_for(plan: Plan, node_id: &str, action: NodeAction) -> CmdResult<Plan> {
    let invalid = |m: &str| CoreError::new(ErrorCode::InvalidInput, m);
    let step = plan
        .steps
        .into_iter()
        .find(|s| s.id == node_id)
        .ok_or_else(|| invalid("this node is not an action of the workflow"))?;
    let module = catalog()
        .get(&step.module)
        .ok_or_else(|| invalid("this step's module is unknown"))?;
    let has = match action {
        NodeAction::Test => module.has_health(),
        NodeAction::Install => false,
        _ => module.manifest.service.is_some(),
    };
    if module.manifest.executor != workflow::Executor::SshScript || !has {
        return Err(invalid(match action {
            NodeAction::Test => "this node has no health check",
            _ => "this node has no service to start or stop",
        }));
    }
    Ok(Plan {
        steps: vec![step],
        waits_for: vec![Vec::new()],
        incoming: vec![Vec::new()],
    })
}

/// Checks and starts a node action; returns its run id. Stop and Restart
/// (and Install) need `confirmed`, refused before anything reaches the host.
pub(crate) async fn workflow_node_action(
    app: &Arc<App>,
    req: NodeActionRequest,
    sink: Sink<super::RunEvent>,
) -> CmdResult<String> {
    let needs_yes = matches!(
        req.action,
        NodeAction::Install | NodeAction::Stop | NodeAction::Restart
    );
    if needs_yes && !req.confirmed {
        let what = match req.action {
            NodeAction::Stop => "Stopping the service",
            NodeAction::Restart => "Restarting the service",
            _ => "Installing this node",
        };
        return Err(CoreError::new(
            ErrorCode::Unauthorized,
            format!("{what} needs your confirmation first."),
        ));
    }
    // A password typed for this action is meant for the node's host, so it
    // comes before a cached one there.
    let host = super::health::saved_graph(app, &req.workflow_id)
        .ok()
        .and_then(|graph| host_of(&graph, &req.node_id));
    let (sudo, sudo_by_host) = match (req.sudo.filter(|s| !s.is_empty()), host) {
        (Some(password), Some(host_id)) => (None, HashMap::from([(host_id, password)])),
        (password, _) => (password, HashMap::new()),
    };
    let run = RunRequest {
        workflow_id: req.workflow_id,
        mode: RunMode::Only(req.node_id.clone()),
        sudo,
        sudo_by_host,
        serials: HashMap::new(),
        max_parallel_hosts: None,
    };
    let op = match req.action {
        NodeAction::Install => None,
        action => Some(Op::Service(req.node_id, action)),
    };
    start(app, run, op, sink).await
}

/// The SSH host node `node_id` of `graph` runs on, if any.
fn host_of(graph: &Workflow, node_id: &str) -> Option<String> {
    graph
        .edges
        .iter()
        .filter(|e| e.kind == workflow::EdgeKind::Target && e.from == node_id)
        .find_map(
            |e| match graph.node(&e.to).and_then(|n| n.binding.as_ref()) {
                Some(Binding::Host { host_id }) => Some(host_id.clone()),
                _ => None,
            },
        )
}

fn precondition(message: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Precondition, message)
}

/// Runs one node action on its host.
pub(super) async fn run_node(
    ctx: &StepCtx<'_>,
    hosts: &Hosts,
    node: &CheckedNode,
    action: NodeAction,
) -> StepResult {
    let Binding::Host { host_id } = &node.target else {
        return Err(precondition("this step runs on an SSH host"));
    };
    let module = catalog()
        .get(&node.module)
        .ok_or_else(|| precondition("this step's module is unknown"))?;
    let lane = hosts.lane(host_id);
    let mut slot = lane.lock().await;
    let host = prepare(ctx, &mut slot, host_id).await?;
    check_os(ctx, host, module).await?;
    let title = ctx.title(&node.id);
    if action == NodeAction::Test {
        return super::health::monitor_step(ctx, host, node, &title).await;
    }
    let service = module
        .manifest
        .service
        .as_ref()
        .ok_or_else(|| precondition("this node has no service to start or stop"))?;
    let pkg = host.facts.as_ref().and_then(|f| f.pkg);
    let (script, args) = service_args(service, action, pkg).map_err(precondition)?;
    check_sudo(ctx, host).await?;
    let verb = action.as_str();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let label = format!("{verb} {}", args[1..].join(" "));
    let timeout = Duration::from_secs(ACTION_SECS);
    let code = run_fixed(ctx, host, node, &label, script, &args, timeout).await?;
    if code != 0 {
        return Err(Failure::exit(
            code,
            format!("{label} failed with exit status {code}"),
        ));
    }
    let wait = match action {
        NodeAction::Start | NodeAction::Restart => SERVICE_TEST_WAIT_SECS,
        _ => 0,
    };
    let done = match action {
        NodeAction::Start => "started",
        NodeAction::Stop => "stopped",
        _ => "restarted",
    };
    let detail = match super::health::health_after(ctx, host, node, &title, wait).await {
        None => done.to_string(),
        Some(h) if wait > 0 && h.state == HealthState::Stopped => {
            return Err(Failure::new(
                FailureKind::Exit,
                format!("{done}, but the service is not running: {}", h.detail),
            ))
        }
        Some(h) => format!("{done}; {}: {}", h.state.label(), h.detail),
    };
    Ok(Outcome {
        detail,
        changed: Some(true),
        exit_code: Some(0),
        verdict: None,
    })
}

#[cfg(test)]
mod tests;
