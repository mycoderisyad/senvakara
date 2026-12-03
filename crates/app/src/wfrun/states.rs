//! Node states (ADR-038): what each node of a workflow is doing on one
//! host, with the actions that state allows. Built on the per-host health
//! batch: at most one exec per host per call (the facts probe joins the
//! batch when the host has no cached facts), and none without an open
//! connection unless the caller asks to connect. The last health result of
//! each node is kept in memory, never in a table.

use super::health::{pkgs_of, run_batch_with_facts, saved_graph};
use crate::state::CmdResult;
use crate::workflows::catalog;
use crate::App;
use senvakara_storage::Db;
use senvakara_workflow::{
    actions_for, derive_state, host_exports, probes, ActionSpec, Binding, CheckVerdict, EdgeKind,
    Executor, Health, NodeState, Workflow,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Runs read for the last check of each node, newest first.
const CHECK_RUNS: usize = 10;

/// One node's state as a card shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeStateView {
    pub node_id: String,
    pub state: NodeState,
    pub detail: String,
    /// When its health was last read, in milliseconds since the Unix epoch;
    /// `None` when never.
    pub checked_at: Option<u64>,
    pub actions: Vec<ActionSpec>,
}

/// The last health of one host's nodes by (workflow, node), with when it
/// was read.
type HostHealth = HashMap<(String, String), (Health, u64)>;

/// The last health of each node, by host.
#[derive(Debug, Default)]
pub(crate) struct NodeHealthCache {
    hosts: Mutex<HashMap<String, HostHealth>>,
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl NodeHealthCache {
    /// Keeps `results` (node id, health) of `workflow_id` on `host_id`, read
    /// now.
    pub(crate) fn store_all(&self, host_id: &str, workflow_id: &str, results: &[(String, Health)]) {
        let at = now_ms();
        let mut hosts = self.hosts.lock().unwrap();
        let host = hosts.entry(host_id.to_string()).or_default();
        for (node_id, health) in results {
            host.insert(
                (workflow_id.to_string(), node_id.clone()),
                (health.clone(), at),
            );
        }
    }

    fn get(&self, host_id: &str, workflow_id: &str, node_id: &str) -> Option<(Health, u64)> {
        let hosts = self.hosts.lock().unwrap();
        let key = (workflow_id.to_string(), node_id.to_string());
        hosts.get(host_id)?.get(&key).cloned()
    }

    /// Forgets everything known about the nodes on `host_id`.
    pub(crate) fn drop_host(&self, host_id: &str) {
        self.hosts.lock().unwrap().remove(host_id);
    }
}

/// The ssh_script nodes of `graph` that run on `host_id`, in graph order.
fn nodes_on<'a>(graph: &'a Workflow, host_id: &str) -> Vec<&'a senvakara_workflow::Node> {
    graph
        .nodes
        .iter()
        .filter(|n| {
            catalog()
                .get(&n.module)
                .is_some_and(|m| m.manifest.executor == Executor::SshScript)
        })
        .filter(|n| {
            graph.edges.iter().any(|e| {
                e.kind == EdgeKind::Target
                    && e.from == n.id
                    && matches!(
                        graph.node(&e.to).and_then(|t| t.binding.as_ref()),
                        Some(Binding::Host { host_id: h }) if h == host_id
                    )
            })
        })
        .collect()
}

/// The last check of each of `wanted`: a dry run's verdict, or a real run
/// in which the node succeeded (an apply leaves its check up to date).
pub(crate) fn last_checks(
    db: &Db,
    workflow_id: &str,
    wanted: &BTreeSet<String>,
) -> BTreeMap<String, CheckVerdict> {
    let mut out = BTreeMap::new();
    let Ok(runs) = db.list_workflow_runs(workflow_id, CHECK_RUNS) else {
        return out;
    };
    for run in runs {
        let real = matches!(run.mode.as_str(), "full" | "node" | "from_here" | "retry");
        if run.mode != "dry_run" && !real {
            continue;
        }
        let Ok(detail) = db.get_run_detail(&run.id) else {
            continue;
        };
        for step in detail.steps {
            let Some(node_id) = step.node_id.filter(|id| wanted.contains(id)) else {
                continue;
            };
            if out.contains_key(&node_id) {
                continue;
            }
            let verdict = if real {
                (step.status == "succeeded").then_some(CheckVerdict::UpToDate)
            } else {
                match step.result.get("verdict").and_then(|v| v.as_str()) {
                    Some("will_change") => Some(CheckVerdict::WillChange),
                    Some("up_to_date") => Some(CheckVerdict::UpToDate),
                    _ => None,
                }
            };
            if let Some(v) = verdict {
                out.insert(node_id, v);
            }
        }
        if out.len() == wanted.len() {
            break;
        }
    }
    out
}

/// The state of every node of `workflow_id` on `host_id`. With `live` it
/// connects when needed and reads health now; without it, it reads health
/// only over a connection that is already open (like Watch) and otherwise
/// uses what was read last. Unsupported needs only the cached facts.
pub(crate) async fn workflow_node_states(
    app: &Arc<App>,
    workflow_id: String,
    host_id: String,
    live: bool,
) -> CmdResult<Vec<NodeStateView>> {
    let graph = saved_graph(app, &workflow_id)?;
    let nodes = nodes_on(&graph, &host_id);
    let wanted: BTreeSet<String> = nodes.iter().map(|n| n.id.clone()).collect();
    let mut facts = crate::facts::cached(app, &host_id);
    let conn = if live {
        Some(app.state.connection(&host_id).await?)
    } else {
        app.state.live(&host_id)
    };
    if let Some(conn) = conn {
        let (all, skipped) = probes(&graph, catalog(), &pkgs_of(&host_id, facts.as_ref()));
        let mine: Vec<_> = all.into_iter().filter(|p| p.host_id == host_id).collect();
        let need_facts = facts.is_none();
        if !mine.is_empty() || need_facts {
            let system = host_exports(facts.as_ref());
            let heads: Vec<String> = mine.iter().map(|p| format!("{system}{}", p.head)).collect();
            let pairs: Vec<(&str, &str)> = heads
                .iter()
                .zip(&mine)
                .map(|(head, p)| (head.as_str(), p.body.as_str()))
                .collect();
            let (results, probed) = run_batch_with_facts(&conn, &pairs, 0, need_facts).await?;
            if let Some(probed) = probed {
                // Saved before the health is kept, so a new machine id
                // clears the older results, not these.
                if crate::facts::save(app, &host_id, &probed).is_ok() {
                    facts = Some(probed);
                }
            }
            let fresh: Vec<(String, Health)> =
                mine.into_iter().map(|p| p.node_id).zip(results).collect();
            app.state
                .node_health
                .store_all(&host_id, &workflow_id, &fresh);
        }
        // Skipped nodes carry no host; keep those on this host only.
        let skipped: Vec<(String, Health)> = skipped
            .into_iter()
            .filter(|(id, _)| wanted.contains(id))
            .collect();
        app.state
            .node_health
            .store_all(&host_id, &workflow_id, &skipped);
    }
    let checks = last_checks(&app.state.db.lock().unwrap(), &workflow_id, &wanted);
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        let Some(module) = catalog().get(&node.module) else {
            continue;
        };
        let known = app.state.node_health.get(&host_id, &workflow_id, &node.id);
        let health = known.as_ref().map(|(h, _)| h);
        let (state, detail) = derive_state(
            facts.as_ref(),
            module,
            health,
            checks.get(&node.id).copied(),
        );
        out.push(NodeStateView {
            node_id: node.id.clone(),
            state,
            detail,
            checked_at: known.map(|(_, at)| at),
            actions: actions_for(state, module),
        });
    }
    Ok(out)
}
