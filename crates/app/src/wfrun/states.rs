//! Node states (ADR-038): what each node of a workflow is doing on one
//! host, with the actions that state allows and its details (WF-PROD-33).
//! Built on the per-host health batch: at most one exec per host per call
//! (the facts probe and the user-level detail probes join the batch), and
//! none without an open connection unless the caller asks to connect. The
//! last health and details of each node are kept in memory, never in a
//! table. Root-only details never join: see `detail.rs`.

use super::health::{pkgs_of, run_host_batch, saved_graph};
use crate::state::CmdResult;
use crate::workflows::catalog;
use crate::App;
use senvakara_storage::Db;
use senvakara_workflow::{
    actions_for, derive_state, detail_probes, detail_summary, host_exports, probes, ActionSpec,
    BindKind, Binding, CheckVerdict, EdgeKind, Executor, Health, NodeDetail, NodeState, Workflow,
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
    /// What the user-level detail probes found last (WF-PROD-33); empty
    /// when none ran. A host node carries its resources here.
    #[serde(default)]
    pub details: Vec<NodeDetail>,
    /// One line about the details for the card, such as "listening on 80,
    /// 443".
    #[serde(default)]
    pub summary: Option<String>,
}

/// The last health of one host's nodes by (workflow, node), with when it
/// was read.
type HostHealth = HashMap<(String, String), (Health, u64)>;
/// The last details of one host's nodes by (workflow, node).
type HostDetails = HashMap<(String, String), Vec<NodeDetail>>;

/// The last health and details of each node, by host.
#[derive(Debug, Default)]
pub(crate) struct NodeHealthCache {
    hosts: Mutex<HashMap<String, HostHealth>>,
    details: Mutex<HashMap<String, HostDetails>>,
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

    /// Keeps the details (node id, details) of `workflow_id` on `host_id`.
    pub(crate) fn store_details(
        &self,
        host_id: &str,
        workflow_id: &str,
        found: Vec<(String, Vec<NodeDetail>)>,
    ) {
        let mut hosts = self.details.lock().unwrap();
        let host = hosts.entry(host_id.to_string()).or_default();
        for (node_id, details) in found {
            host.insert((workflow_id.to_string(), node_id), details);
        }
    }

    fn details(&self, host_id: &str, workflow_id: &str, node_id: &str) -> Vec<NodeDetail> {
        let hosts = self.details.lock().unwrap();
        let key = (workflow_id.to_string(), node_id.to_string());
        hosts
            .get(host_id)
            .and_then(|h| h.get(&key))
            .cloned()
            .unwrap_or_default()
    }

    /// Forgets everything known about the nodes on `host_id`.
    pub(crate) fn drop_host(&self, host_id: &str) {
        self.hosts.lock().unwrap().remove(host_id);
        self.details.lock().unwrap().remove(host_id);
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

/// The last check of each of `wanted`: a dry run's verdict (of the whole
/// workflow or of some steps), or a real run in which the node succeeded
/// (an apply leaves its check up to date).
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
        let real = matches!(
            run.mode.as_str(),
            "full" | "node" | "from_here" | "frame" | "selection" | "retry"
        );
        let dry = matches!(run.mode.as_str(), "dry_run" | "dry_steps");
        if !dry && !real {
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
        let pkgs = pkgs_of(&host_id, facts.as_ref());
        let (all, skipped) = probes(&graph, catalog(), &pkgs);
        let mine: Vec<_> = all.into_iter().filter(|p| p.host_id == host_id).collect();
        let found = detail_probes(&graph, catalog(), &pkgs);
        let details: Vec<_> = found.iter().filter(|p| p.host_id == host_id).collect();
        let need_facts = facts.is_none();
        if !mine.is_empty() || !details.is_empty() || need_facts {
            let system = host_exports(facts.as_ref());
            let heads: Vec<String> = mine.iter().map(|p| format!("{system}{}", p.head)).collect();
            let pairs: Vec<(&str, &str)> = heads
                .iter()
                .zip(&mine)
                .map(|(head, p)| (head.as_str(), p.body.as_str()))
                .collect();
            let (results, read, probed) =
                run_host_batch(&conn, &pairs, &details, 0, need_facts).await?;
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
            let read = details
                .iter()
                .map(|p| p.node_id.clone())
                .zip(read)
                .collect();
            app.state
                .node_health
                .store_details(&host_id, &workflow_id, read);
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
        let details = app
            .state
            .node_health
            .details(&host_id, &workflow_id, &node.id);
        out.push(NodeStateView {
            node_id: node.id.clone(),
            state,
            detail,
            checked_at: known.map(|(_, at)| at),
            actions: actions_for(state, module),
            summary: detail_summary(&details),
            details,
        });
    }
    out.extend(anchor_views(app, &graph, &workflow_id, &host_id));
    Ok(out)
}

/// The host nodes bound to `host_id` that have details: state Unknown and
/// never checked, so a card shows no health word for them, only the
/// details and their summary.
fn anchor_views(
    app: &App,
    graph: &Workflow,
    workflow_id: &str,
    host_id: &str,
) -> Vec<NodeStateView> {
    let bound = |n: &&senvakara_workflow::Node| {
        matches!(&n.binding, Some(Binding::Host { host_id: h }) if h == host_id)
            && catalog()
                .get(&n.module)
                .is_some_and(|m| m.manifest.binds == Some(BindKind::Host))
    };
    graph
        .nodes
        .iter()
        .filter(bound)
        .filter_map(|n| {
            let details = app.state.node_health.details(host_id, workflow_id, &n.id);
            (!details.is_empty()).then(|| NodeStateView {
                node_id: n.id.clone(),
                state: NodeState::Unknown,
                detail: String::new(),
                checked_at: None,
                actions: Vec::new(),
                summary: detail_summary(&details),
                details,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wfrun::tests::{app_in, saved};
    use senvakara_storage::RunStart;

    /// Records a finished run of `mode` in which "seed" succeeded with
    /// `result`.
    fn record(db: &mut Db, workflow_id: &str, mode: &str, result: serde_json::Value) {
        let summary = serde_json::json!({ "workflow": "Imported", "steps": 1 });
        let start = RunStart {
            workflow_id,
            mode,
            parent_run_id: None,
            summary: &summary,
            graph_snapshot: None,
            graph_sha256: None,
        };
        let run_id = db
            .start_workflow_run(&start, &[("seed", "automation.custom_script")])
            .unwrap();
        db.set_step(&run_id, 0, "succeeded", Some(&result)).unwrap();
        db.finish_run(&run_id, "succeeded", &summary).unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_dry_run_of_some_steps_gives_its_verdict_and_never_counts_as_an_apply() {
        let dir = std::env::temp_dir().join(format!("sv-checks-{}", uuid::Uuid::new_v4()));
        let app = app_in(&dir);
        let id = saved(&app, false);
        let wanted = BTreeSet::from(["seed".to_string()]);
        let mut db = app.state.db.lock().unwrap();
        record(&mut db, &id, "selection", serde_json::json!({}));
        assert_eq!(
            last_checks(&db, &id, &wanted).get("seed"),
            Some(&CheckVerdict::UpToDate)
        );
        // A succeeded step of a dry run is its check's verdict, not an apply.
        let will = serde_json::json!({ "verdict": "will_change" });
        record(&mut db, &id, "dry_steps", will);
        assert_eq!(
            last_checks(&db, &id, &wanted).get("seed"),
            Some(&CheckVerdict::WillChange)
        );
        drop(db);
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
