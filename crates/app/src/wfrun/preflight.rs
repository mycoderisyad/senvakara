//! Preflight before a run (WF-PROD-23): the rules live in
//! `senvakara_workflow::preflight`; this part reaches the hosts. Per host it
//! takes the pooled connection (connecting when needed), runs the fixed,
//! read-only preflight script once as the signed-in user, and, when steps
//! there run as root, checks the password a run would use there (given for
//! the host, cached, or given for the run; ADR-037) with the same
//! `sudo -k -S -p '' -- true` a run uses. Nothing on a host changes.
//! A password sudo accepts is cached for the host; one it refuses is
//! dropped from the cache.

use super::remote::{password_line, sudo_check};
use super::sudo_cache::{missing_password, resolve};
use super::{dry_run_needs_root, schedule, RunMode};
use crate::state::{db_err, CmdResult};
use crate::workflows::catalog;
use crate::App;
use senvakara_adapters_ssh::{ExecEnd, Secret};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::{
    self as workflow, host_items, load_graph, parse_host_facts, plan, problem_items, Binding,
    CheckedNode, Executor, Level, PreflightItem, PreflightReport, PREFLIGHT_SCRIPT,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;

/// Longest wait for the preflight script on one host.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(20);

/// What the run confirmation is about to start.
pub struct PreflightRequest {
    pub workflow_id: String,
    pub mode: RunMode,
    /// The sudo password the user typed for every host, if any; checked,
    /// cached only once sudo accepted it.
    pub sudo: Option<Secret>,
    /// Sudo password per host id; comes before the cache and `sudo`.
    pub sudo_by_host: HashMap<String, Secret>,
}

fn item(host_id: Option<&str>, level: Level, code: &'static str, message: String) -> PreflightItem {
    PreflightItem {
        host_id: host_id.map(str::to_string),
        node_id: None,
        level,
        code,
        message,
    }
}

/// Checks a saved workflow for a run in `req.mode` and reports every
/// finding. Fails only when the workflow cannot be read at all; everything
/// that would stop the run is a blocker in the report.
pub(crate) async fn workflow_preflight(
    app: &Arc<App>,
    req: PreflightRequest,
) -> CmdResult<PreflightReport> {
    let record = app
        .state
        .db
        .lock()
        .unwrap()
        .get_workflow(&req.workflow_id)
        .map_err(|e| db_err("workflow", e))?;
    let graph = load_graph(record.graph).map_err(|e| {
        CoreError::new(
            ErrorCode::InvalidInput,
            format!("this workflow could not be read: {e}"),
        )
    })?;
    let blocked = |code, message: String| {
        Ok(PreflightReport::new(vec![item(
            None,
            Level::Blocker,
            code,
            message,
        )]))
    };
    let unreviewed = workflow::unreviewed_nodes(&graph);
    if let Some(message) = workflow::review_first(&unreviewed, catalog()) {
        return blocked("unreviewed", message);
    }
    let plan = match plan(&graph, catalog()) {
        Ok(plan) => plan,
        Err(problems) => return Ok(PreflightReport::new(problem_items(&problems))),
    };
    if plan.steps.is_empty() {
        return blocked("no_actions", "This workflow has no actions to run.".into());
    }
    let mode = match schedule(app, &record.id, &req.mode, &plan) {
        Ok((_, mode)) => mode,
        Err(e) => return blocked("invalid", e.message),
    };
    let covered = workflow::covers(&plan, &mode);
    let dry_run = req.mode == RunMode::DryRun;
    let mut items = Vec::new();

    // The SSH steps of the run, grouped by host in plan order.
    let mut hosts: Vec<(String, Vec<CheckedNode>)> = Vec::new();
    for (step, _) in plan.steps.iter().zip(&covered).filter(|(_, on)| **on) {
        let Binding::Host { host_id } = &step.target else {
            continue;
        };
        let ssh = catalog()
            .get(&step.module)
            .is_some_and(|m| m.manifest.executor == Executor::SshScript);
        if !ssh {
            continue;
        }
        match hosts.iter_mut().find(|(id, _)| id == host_id) {
            Some((_, steps)) => steps.push(step.clone()),
            None => hosts.push((host_id.clone(), vec![step.clone()])),
        }
    }
    let mut tasks = JoinSet::new();
    for (index, (host_id, steps)) in hosts.into_iter().enumerate() {
        let root_here = if dry_run {
            let lone = workflow::Plan {
                waits_for: vec![Vec::new(); steps.len()],
                incoming: vec![Vec::new(); steps.len()],
                steps: steps.clone(),
            };
            dry_run_needs_root(&lone, &graph)
        } else {
            steps.iter().any(|s| s.needs_root)
        };
        let sudo = resolve(app, &host_id, &req.sudo_by_host, &req.sudo);
        let app = app.clone();
        tasks.spawn(async move {
            let found = check_host(&app, &host_id, &steps, root_here, sudo).await;
            (index, found)
        });
    }
    let mut per_host = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok(found) => per_host.push(found),
            Err(e) => items.push(item(
                None,
                Level::Blocker,
                "internal",
                format!("A host check stopped unexpectedly ({e})."),
            )),
        }
    }
    per_host.sort_by_key(|(index, _)| *index);
    items.extend(per_host.into_iter().flat_map(|(_, found)| found));
    Ok(PreflightReport::new(items))
}

/// `text` as a sentence: a capital first letter and a full stop.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    format!(
        "{}{}.",
        first.map(String::from).unwrap_or_default(),
        chars.as_str()
    )
}

/// Everything preflight finds on one host.
async fn check_host(
    app: &App,
    host_id: &str,
    steps: &[CheckedNode],
    root_here: bool,
    sudo: Option<Secret>,
) -> Vec<PreflightItem> {
    let at = Some(host_id);
    let name = match app.state.db.lock().unwrap().get_host(host_id) {
        Ok(host) => host.display_name,
        Err(_) => {
            let message = "A host this workflow runs on is no longer in Hosts.".to_string();
            return vec![item(at, Level::Blocker, "unknown_host", message)];
        }
    };
    let conn = match app.state.connection(host_id).await {
        Ok(conn) => conn,
        Err(e) => {
            let message = format!(
                "{name} could not be reached or signed in to ({}).",
                e.message
            );
            return vec![item(at, Level::Blocker, "unreachable", message)];
        }
    };
    let read = tokio::time::timeout(SCRIPT_TIMEOUT, conn.exec(&["bash", "-c", PREFLIGHT_SCRIPT]));
    let output = match read.await {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => {
            let e = crate::state::to_core("preflight", e);
            let message = format!("{name} could not be checked ({}).", e.message);
            return vec![item(at, Level::Blocker, "unreachable", message)];
        }
        Err(_) => {
            let message = format!("{name} did not answer the preflight check in time.");
            return vec![item(at, Level::Blocker, "unreachable", message)];
        }
    };
    let facts = parse_host_facts(&output.stdout_str());
    let pairs: Vec<_> = steps
        .iter()
        .filter_map(|s| catalog().get(&s.module).map(|m| (s, m)))
        .collect();
    let mut items = Vec::new();
    if root_here && sudo.is_none() {
        let message = missing_password(app, host_id);
        items.push(item(
            at,
            Level::Blocker,
            "sudo_password",
            sentence(&message),
        ));
    }
    items.extend(host_items(host_id, &name, &facts, &pairs, root_here));
    let Some(line) = password_line(&sudo).filter(|_| root_here && facts.sudo != Some(false)) else {
        return items;
    };
    match sudo_check(&conn, &line).await {
        Ok(ExecEnd::Exited(0)) => {
            if let Some(password) = &sudo {
                app.state.sudo_cache.store(host_id, password);
            }
        }
        Ok(ExecEnd::Exited(_)) => items.push({
            app.state.sudo_cache.forget(Some(host_id));
            item(
            at,
            Level::Blocker,
            "sudo_rejected",
            format!("{name} did not accept the sudo password. Enter the password of the account Senvakara signs in with."),
        )
        }),
        Ok(_) | Err(_) => items.push(item(
            at,
            Level::Warning,
            "sudo_unchecked",
            format!("The sudo password could not be checked on {name}."),
        )),
    }
    items
}
