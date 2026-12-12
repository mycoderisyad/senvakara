//! Set up monitoring (MON-IMPL-40): install, update and remove the agent
//! as an ordinary workflow run of the `monitoring.agent` module, so the
//! run shows in the run tab, asks for sudo per run and is recorded.
//!
//! - One saved workflow per host ("Monitoring agent on <host>"): a host
//!   anchor and the agent node. It is found again by its content, not its
//!   name, and its parameters are rewritten before each run.
//! - The per-host write secret is made once and kept in Credential Manager;
//!   the workflow holds only its SHA-256 (`secret_sha256`), which the host
//!   cannot use in its place.
//! - `agent_sha256` is the hash compiled into this build for the host's
//!   machine type (host facts, probed when missing). The binary itself is
//!   uploaded by the run (`wfrun::remote::script`).
//! - Removing forgets the secret and what is known of the agent once the
//!   run succeeded.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use senvakara_adapters_ssh::Secret;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_storage::Db;
use senvakara_workflow::{load_graph, Binding, Edge, EdgeKind, Node, Permissions, Workflow};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{forget_host, secret, state, with_vault};
use crate::agentbin::{self, AgentTarget};
use crate::flow::FlowEvent;
use crate::sink::Sink;
use crate::state::{db_err, CmdResult};
use crate::wfrun::{self, RunEvent, RunMode, RunRequest, RunStatus, WorkflowRemoveRequest};
use crate::App;

/// The module the agent is installed with.
pub(crate) const MODULE: &str = "monitoring.agent";
/// Node ids in a host's agent workflow.
pub(crate) const HOST_NODE: &str = "host";
pub(crate) const AGENT_NODE: &str = "agent";
/// Stands in for the hashes a Remove does not use when they are unknown.
const UNUSED_SHA256: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The agent's settings on a host (the module's parameters other than the
/// ones Senvakara fills in).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOptions {
    /// 5, 10, 15, 20, 30 or 60.
    pub sample_interval_secs: u32,
    /// 16 to 65 536 MiB.
    pub store_cap_mb: u32,
    pub docker_gate: bool,
    pub add_session_user: bool,
    pub force_downgrade: bool,
}

impl Default for AgentOptions {
    fn default() -> Self {
        Self {
            sample_interval_secs: 15,
            store_cap_mb: 256,
            docker_gate: true,
            add_session_user: true,
            force_downgrade: false,
        }
    }
}

/// A started install, update or remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentRun {
    pub host_id: String,
    pub workflow_id: String,
    pub node_id: String,
    pub run_id: String,
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

fn check(options: &AgentOptions) -> CmdResult<()> {
    if ![5, 10, 15, 20, 30, 60].contains(&options.sample_interval_secs) {
        return Err(invalid(
            "the sample interval must be 5, 10, 15, 20, 30 or 60 seconds",
        ));
    }
    if !(16..=65_536).contains(&options.store_cap_mb) {
        return Err(invalid("the store cap must be 16 to 65536 MiB"));
    }
    Ok(())
}

/// What the run fills in for one host.
pub(crate) struct Filled {
    pub agent_sha256: String,
    pub secret_sha256: String,
}

/// The agent workflow of `host_id`.
pub(crate) fn graph(host_id: &str, options: &AgentOptions, filled: &Filled) -> Workflow {
    let host = Node {
        id: HOST_NODE.into(),
        module: "host.ssh".into(),
        binding: Some(Binding::Host {
            host_id: host_id.into(),
        }),
        ..Default::default()
    };
    let params: BTreeMap<String, Value> = [
        ("agent_sha256", json!(filled.agent_sha256)),
        ("agent_version", json!(agentbin::VERSION)),
        ("secret_sha256", json!(filled.secret_sha256)),
        (
            "sample_interval_secs",
            json!(options.sample_interval_secs.to_string()),
        ),
        ("store_cap_mb", json!(options.store_cap_mb)),
        ("docker_gate", json!(options.docker_gate)),
        ("add_session_user", json!(options.add_session_user)),
        ("force_downgrade", json!(options.force_downgrade)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let agent = Node {
        id: AGENT_NODE.into(),
        module: MODULE.into(),
        x: 280.0,
        params,
        ..Default::default()
    };
    Workflow {
        nodes: vec![host, agent],
        edges: vec![Edge {
            from: AGENT_NODE.into(),
            to: HOST_NODE.into(),
            kind: EdgeKind::Target,
            when: Default::default(),
        }],
        permissions: Permissions {
            root: true,
            install: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The saved agent workflow of `host_id`, if there is one.
pub(crate) fn find(db: &Db, host_id: &str) -> CmdResult<Option<String>> {
    for record in db.list_workflows().map_err(|e| db_err("workflow", e))? {
        let Ok(graph) = load_graph(record.graph) else {
            continue;
        };
        let bound = graph.node(HOST_NODE).and_then(|n| n.binding.as_ref())
            == Some(&Binding::Host {
                host_id: host_id.into(),
            });
        let agent = graph.node(AGENT_NODE).is_some_and(|n| n.module == MODULE);
        if bound && agent && graph.nodes.len() == 2 {
            return Ok(Some(record.id));
        }
    }
    Ok(None)
}

/// Saves the agent workflow of `host_id`; returns its id.
fn save(app: &App, host_id: &str, graph: &Workflow) -> CmdResult<String> {
    let db = app.state.db.lock().unwrap();
    let name = db
        .get_host(host_id)
        .map(|h| format!("Monitoring agent on {}", h.display_name))
        .map_err(|e| db_err("host", e))?;
    let id = find(&db, host_id)?;
    Ok(crate::workflows::save(&db, id, name, graph)?.id)
}

/// `uname -m` of `host_id`, from its facts, probed when missing.
async fn machine(app: &Arc<App>, host_id: &str) -> CmdResult<String> {
    if let Some(arch) = crate::facts::cached(app, host_id).and_then(|f| f.arch) {
        return Ok(arch);
    }
    let conn = app.state.connection(host_id).await?;
    crate::facts::probe_and_save(app, host_id, &conn).await?;
    crate::facts::cached(app, host_id)
        .and_then(|f| f.arch)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::UnsupportedCapability,
                "the host did not say its machine type (uname -m)",
            )
        })
}

/// The hash this build ships for `machine`.
pub(crate) fn shipped_sha256(machine: &str) -> CmdResult<&'static str> {
    AgentTarget::for_machine(machine)?
        .expected_sha256()
        .ok_or_else(|| CoreError::new(ErrorCode::UnsupportedCapability, agentbin::NOT_BUNDLED))
}

/// Saves the agent workflow of each host and starts its run (install, or
/// update when an agent is there). `sudo_by_host` comes before `sudo`.
pub(crate) async fn install(
    app: &Arc<App>,
    host_ids: Vec<String>,
    options: AgentOptions,
    sudo: Option<Secret>,
    mut sudo_by_host: HashMap<String, Secret>,
    sink: Sink<RunEvent>,
) -> CmdResult<Vec<AgentRun>> {
    check(&options)?;
    if host_ids.is_empty() {
        return Err(invalid("choose at least one host"));
    }
    // Every refusal comes before the first run.
    let mut prepared = Vec::new();
    for host_id in &host_ids {
        let agent_sha256 = shipped_sha256(&machine(app, host_id).await?)?.to_string();
        let secret = with_vault(app, |vault| secret::saved_or_new(vault, host_id))?;
        let filled = Filled {
            agent_sha256,
            secret_sha256: secret.hash_hex(),
        };
        let workflow_id = save(app, host_id, &graph(host_id, &options, &filled))?;
        prepared.push((host_id.clone(), workflow_id));
    }
    let mut runs = Vec::new();
    for (host_id, workflow_id) in prepared {
        let request = RunRequest {
            workflow_id: workflow_id.clone(),
            mode: RunMode::Full,
            sudo: sudo_by_host.remove(&host_id).or_else(|| sudo.clone()),
            sudo_by_host: HashMap::new(),
            serials: HashMap::new(),
            max_parallel_hosts: None,
        };
        let run_sink = after_install(app, &host_id, sink.clone());
        let run_id = wfrun::workflow_execute(app, request, run_sink).await?;
        runs.push(AgentRun {
            host_id,
            workflow_id,
            node_id: AGENT_NODE.into(),
            run_id,
        });
    }
    Ok(runs)
}

/// After a run on `host_id`: drops what is known of its agent so the next
/// sync asks again; after a successful remove also forgets the write
/// secret and the agent's record.
fn settled(app: &App, host_id: &str, removed: bool) {
    forget_host(app, host_id);
    state(app).last_sync.lock().unwrap().remove(host_id);
    if removed {
        if let Err(e) = forget(app, host_id) {
            crate::logging::warn(&format!("monitoring agent: {}", e.message));
        }
    }
}

/// `sink` that calls [`settled`] once an install or update is over.
fn after_install(app: &Arc<App>, host_id: &str, sink: Sink<RunEvent>) -> Sink<RunEvent> {
    let weak = Arc::downgrade(app);
    let host = host_id.to_string();
    Arc::new(move |event: RunEvent| {
        if let (RunEvent::Done { .. }, Some(app)) = (&event, weak.upgrade()) {
            settled(&app, &host, false);
        }
        sink(event)
    })
}

/// Forgets `host_id`'s write secret and the agent's record.
pub(crate) fn forget(app: &App, host_id: &str) -> CmdResult<()> {
    with_vault(app, |vault| secret::forget(vault, host_id))?;
    let _ = app.state.db.lock().unwrap().delete_agent_record(host_id);
    forget_host(app, host_id);
    Ok(())
}

/// Starts the Remove of `host_id`'s agent.
pub(crate) async fn remove(
    app: &Arc<App>,
    host_id: &str,
    sudo: Option<Secret>,
    sink: Sink<FlowEvent>,
) -> CmdResult<AgentRun> {
    let options = AgentOptions::default();
    // Remove uses none of the filled-in values; the workflow still has to
    // check out.
    let agent_sha256 = crate::facts::cached(app, host_id)
        .and_then(|f| f.arch)
        .and_then(|m| shipped_sha256(&m).ok())
        .unwrap_or(UNUSED_SHA256)
        .to_string();
    let secret_sha256 = with_vault(app, |vault| secret::saved(vault, host_id))
        .ok()
        .flatten()
        .map_or_else(|| UNUSED_SHA256.to_string(), |s| s.hash_hex());
    let filled = Filled {
        agent_sha256,
        secret_sha256,
    };
    let workflow_id = save(app, host_id, &graph(host_id, &options, &filled))?;
    let weak = Arc::downgrade(app);
    let host = host_id.to_string();
    let wrapped: Sink<FlowEvent> = Arc::new(move |event: FlowEvent| {
        if let (FlowEvent::Done { status, .. }, Some(app)) = (&event, weak.upgrade()) {
            settled(&app, &host, status == RunStatus::Succeeded.as_str());
        }
        sink(event)
    });
    let run_id = wfrun::workflow_remove(
        app,
        WorkflowRemoveRequest {
            workflow_id: workflow_id.clone(),
            node_id: AGENT_NODE.into(),
            sudo,
        },
        wrapped,
    )
    .await?;
    Ok(AgentRun {
        host_id: host_id.to_string(),
        workflow_id,
        node_id: AGENT_NODE.into(),
        run_id,
    })
}
