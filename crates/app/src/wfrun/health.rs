//! Service health over SSH (plan WF §5, ADR-033): one `bash -s` exec per
//! host runs every `health.sh` of a workflow as the signed-in user, never
//! sudo and never with secrets. On demand only: after an apply, when the
//! user opens a workflow (connected hosts) or presses Refresh. Each probe is
//! the variant for the host's package manager (ADR-035) and learns the
//! host's system as `SV_HOST_*`.

use super::remote::{resolve, HostRun};
use super::runner::{Failure, StepCtx, StepResult};
use super::Outcome;
use crate::state::{db_err, CmdResult};
use crate::workflows::catalog;
use crate::App;
use senvakara_adapters_ssh::{ExecEnd, ExecEvent, ExecLimits, SshConnection};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::{
    batch_script, detail_batch, host_exports, load_graph, parse_batch, parse_detail_batch,
    parse_facts, probe_head, probes, CheckedNode, DetailProbe, FailureKind, Health, HealthState,
    HostFacts, NodeDetail, PackageManager, Workflow, DETAIL_SECS, FACTS_SCRIPT, PROBE_SECS,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Output kept from one host's probes; more is not a health report.
const MAX_OUTPUT: usize = 256 * 1024;
/// Longest a whole batch may take.
const MAX_BATCH: Duration = Duration::from_secs(300);
/// Extra time a batch gets when the facts probe goes first.
const FACTS_SECS: u64 = 20;

/// Runs `(head, body)` probes on `conn` as the signed-in user and returns
/// one result per probe.
pub(super) async fn run_batch(
    conn: &SshConnection,
    probes: &[(&str, &str)],
    wait_secs: u32,
) -> CmdResult<Vec<Health>> {
    if probes.is_empty() {
        return Ok(Vec::new());
    }
    Ok(run_batch_with_facts(conn, probes, wait_secs, false)
        .await?
        .0)
}

/// [`run_batch`], with the facts probe first in the same exec when
/// `with_facts`, so a host is still asked only once.
pub(crate) async fn run_batch_with_facts(
    conn: &SshConnection,
    probes: &[(&str, &str)],
    wait_secs: u32,
    with_facts: bool,
) -> CmdResult<(Vec<Health>, Option<HostFacts>)> {
    let (health, _, facts) = run_host_batch(conn, probes, &[], wait_secs, with_facts).await?;
    Ok((health, facts))
}

/// What one host's batch found: health per probe, details per detail
/// probe, and the facts when they were asked for.
pub(crate) type HostBatch = (Vec<Health>, Vec<Vec<NodeDetail>>, Option<HostFacts>);

/// [`run_batch_with_facts`] with the user-level detail probes of the host
/// after the health probes (WF-PROD-33): still one exec.
pub(crate) async fn run_host_batch(
    conn: &SshConnection,
    probes: &[(&str, &str)],
    details: &[&DetailProbe],
    wait_secs: u32,
    with_facts: bool,
) -> CmdResult<HostBatch> {
    let mut script = batch_script(probes, wait_secs);
    if with_facts {
        script = format!("(\n{FACTS_SCRIPT}\n) </dev/null\n{script}");
    }
    if !details.is_empty() {
        script.push_str(&detail_batch(details));
    }
    let per = u64::from(PROBE_SECS + wait_secs + 3);
    let extra = if with_facts { FACTS_SECS } else { 0 };
    let detail_secs = u64::from(DETAIL_SECS + 3) * details.len() as u64;
    let timeout =
        Duration::from_secs(per * probes.len() as u64 + 10 + extra + detail_secs).min(MAX_BATCH);
    let mut stdout: Vec<u8> = Vec::new();
    let report = conn
        .exec_stream(
            &["bash", "-s"],
            Some(script.as_bytes()),
            ExecLimits {
                timeout,
                drain: Duration::from_secs(2),
            },
            watch::channel(false).1,
            |event| {
                if let ExecEvent::Stdout(bytes) = event {
                    if stdout.len() < MAX_OUTPUT {
                        stdout.extend_from_slice(&bytes);
                    }
                }
            },
            || async {},
        )
        .await
        .map_err(|e| crate::state::to_core("check service health", e))?;
    let text = String::from_utf8_lossy(&stdout);
    // Facts count only before the first probe, so a probe cannot add any.
    let facts = with_facts
        .then(|| parse_facts(text.split("SV_NODE ").next().unwrap_or("")))
        .filter(|f| !f.is_empty());
    let found = parse_detail_batch(&text, details.len());
    let mut results = parse_batch(&text, probes.len());
    if !matches!(report.end, ExecEnd::Exited(_)) {
        // Whatever finished before the cut still counts.
        for h in results.iter_mut() {
            if h.detail == "the host did not run this check" {
                *h = Health::unknown("the health check did not finish");
            }
        }
    }
    Ok((results, found, facts))
}

/// Host id → package manager, for [`probes`], from cached facts.
pub(crate) fn pkgs_of(
    host_id: &str,
    facts: Option<&HostFacts>,
) -> BTreeMap<String, PackageManager> {
    facts
        .and_then(|f| f.pkg)
        .map(|p| BTreeMap::from([(host_id.to_string(), p)]))
        .unwrap_or_default()
}

/// Reads a saved workflow's graph.
pub(crate) fn saved_graph(app: &App, workflow_id: &str) -> CmdResult<Workflow> {
    let record = app
        .state
        .db
        .lock()
        .unwrap()
        .get_workflow(workflow_id)
        .map_err(|e| db_err("workflow", e))?;
    load_graph(record.graph).map_err(|e| {
        CoreError::new(
            ErrorCode::InvalidInput,
            format!("this workflow could not be read: {e}"),
        )
    })
}

/// Checks every service node of `workflow_id` that runs on `host_id`. Returns
/// `(node id, health)`. With `connect` it connects when needed (the user asked);
/// without it (Watch, ADR-034) it uses the host's open connection only and fails
/// with `HostOffline` when there is none.
pub(crate) async fn workflow_health(
    app: &Arc<App>,
    workflow_id: String,
    host_id: String,
    connect: bool,
) -> CmdResult<Vec<(String, Health)>> {
    let graph = saved_graph(app, &workflow_id)?;
    let facts = crate::facts::cached(app, &host_id);
    let (all, skipped) = probes(&graph, catalog(), &pkgs_of(&host_id, facts.as_ref()));
    let mine: Vec<_> = all.into_iter().filter(|p| p.host_id == host_id).collect();
    let mut out: Vec<(String, Health)> = skipped
        .into_iter()
        .filter(|(id, _)| {
            // Skipped nodes carry no host; keep those on this host only.
            graph
                .edges
                .iter()
                .any(|e| e.from == *id && host_of(&graph, &e.to) == Some(host_id.as_str()))
        })
        .collect();
    if mine.is_empty() {
        return Ok(out);
    }
    let conn = if connect {
        app.state.connection(&host_id).await?
    } else {
        app.state.live(&host_id).ok_or_else(|| {
            CoreError::new(
                ErrorCode::HostOffline,
                "the host is not connected, and Watch never connects it",
            )
        })?
    };
    let system = host_exports(facts.as_ref());
    let heads: Vec<String> = mine.iter().map(|p| format!("{system}{}", p.head)).collect();
    let pairs: Vec<(&str, &str)> = heads
        .iter()
        .zip(&mine)
        .map(|(head, p)| (head.as_str(), p.body.as_str()))
        .collect();
    let results = run_batch(&conn, &pairs, 0).await?;
    let fresh: Vec<(String, Health)> = mine.into_iter().map(|p| p.node_id).zip(results).collect();
    app.state
        .node_health
        .store_all(&host_id, &workflow_id, &fresh);
    out.extend(fresh);
    Ok(out)
}

/// Runs the node's `health.sh` once (as the signed-in user, no secrets),
/// letting it wait up to `wait_secs` for the service; logs and returns the
/// result. `None` when the module has no health check.
pub(super) async fn health_after(
    ctx: &StepCtx<'_>,
    host: &HostRun,
    node: &CheckedNode,
    title: &str,
    wait_secs: u32,
) -> Option<Health> {
    let script = resolve(ctx, host, &node.id, &node.module, "health.sh")?;
    let head = format!(
        "{}{}",
        host_exports(host.facts.as_ref()),
        probe_head(&node.params, wait_secs)
    );
    let result = run_batch(&host.conn, &[(&head, &script.text)], wait_secs).await;
    let health = match result {
        Ok(mut list) if !list.is_empty() => list.remove(0),
        Ok(_) => return None,
        Err(e) => Health::unknown(format!("not checked: {}", e.message)),
    };
    ctx.log(format!(
        "[{title}] health: {} ({})",
        health.state.label(),
        health.detail
    ));
    ctx.app.state.node_health.store_all(
        &host.host_id,
        ctx.workflow_id(),
        &[(node.id.clone(), health.clone())],
    );
    Some(health)
}

/// A monitoring node as a run step (WF-IMPL-10): its probe runs once, as the signed-in user
/// and without waiting. What it watches being stopped fails the step, so the steps that use
/// it are skipped; Degraded and Unknown pass with their word, as after an apply. The Test
/// node action reads a service the same way.
pub(super) async fn monitor_step(
    ctx: &StepCtx<'_>,
    host: &HostRun,
    node: &CheckedNode,
    title: &str,
) -> StepResult {
    match health_after(ctx, host, node, title, 0).await {
        Some(h) if h.state == HealthState::Stopped => Err(Failure::new(
            FailureKind::Exit,
            format!("stopped: {}", h.detail),
        )),
        Some(h) => Ok(Outcome {
            detail: format!("{}: {}", h.state.label(), h.detail),
            changed: Some(false),
            exit_code: Some(0),
            verdict: None,
        }),
        None => Err(Failure::new(
            FailureKind::Precondition,
            "this node has no health check",
        )),
    }
}

fn host_of<'a>(graph: &'a Workflow, node_id: &str) -> Option<&'a str> {
    match graph.node(node_id)?.binding.as_ref()? {
        senvakara_workflow::Binding::Host { host_id } => Some(host_id),
        _ => None,
    }
}
