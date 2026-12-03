//! Per-node and per-host workflow calls of the production round: host facts
//! (ADR-035), the scripts a node would run on a host, the sudo cache
//! (ADR-037), node actions, node states and root-only details (ADR-038).
//! The run engine calls are in `wfapi.rs`.

use crate::facts::{self, HostFactsView};
use crate::sink::Sink;
use crate::state::CmdResult;
use crate::wfrun::{
    self, health::saved_graph, NodeActionRequest, NodeDetailRequest, NodeDetailView, NodeStateView,
    RunEvent,
};
use crate::workflows::catalog;
use crate::App;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::{resolve_script, ResolvedScript, SCRIPT_FILES};
use std::sync::Arc;

/// One script a node would run on a host: the file, its variant and source,
/// its text and a warning when the node's edit is passed over there.
pub type ResolvedScriptView = ResolvedScript;

impl App {
    /// What the last facts probe of a host found, with when; never
    /// connects. `None` before the first probe.
    pub fn host_facts(&self, host_id: &str) -> CmdResult<Option<HostFactsView>> {
        facts::host_facts(self, host_id)
    }

    /// Probes a host's facts now (connecting when needed) and caches them.
    pub async fn host_facts_refresh(self: &Arc<Self>, host_id: String) -> CmdResult<HostFactsView> {
        let app = self.clone();
        self.run(async move { facts::host_facts_refresh(&app, host_id).await })
            .await
    }

    /// The scripts node `node_id` of a saved workflow would run, chosen for
    /// the package manager of `host_id` from its cached facts (the base
    /// scripts when `None` or not probed yet), in run order. Never connects.
    pub fn workflow_node_scripts(
        &self,
        workflow_id: &str,
        node_id: &str,
        host_id: Option<&str>,
    ) -> CmdResult<Vec<ResolvedScriptView>> {
        let graph = saved_graph(self, workflow_id)?;
        let invalid = |m: &str| CoreError::new(ErrorCode::InvalidInput, m);
        let node = graph
            .node(node_id)
            .ok_or_else(|| invalid("this node is not in the workflow"))?;
        let module = catalog()
            .get(&node.module)
            .ok_or_else(|| invalid("this node's module is unknown"))?;
        let pkg = host_id
            .and_then(|h| facts::cached(self, h))
            .and_then(|f| f.pkg);
        Ok(SCRIPT_FILES
            .iter()
            .filter_map(|base| resolve_script(module, &node.scripts, base, pkg))
            .collect())
    }

    /// The hosts whose sudo password is cached right now (ids only, never
    /// the passwords).
    pub fn workflow_sudo_cached(&self) -> Vec<String> {
        self.state.sudo_cache.hosts()
    }

    /// Forgets the cached sudo password of one host, or of all with `None`.
    /// The UI calls it with `None` when the Workflows section closes.
    pub fn workflow_sudo_forget(&self, host_id: Option<&str>) {
        self.state.sudo_cache.forget(host_id);
    }

    /// Starts a node action (Install, Start, Stop, Restart, Test) as a
    /// one-step run; returns its run id. Typed events go to `sink`;
    /// [`App::flow_cancel`] stops it. Stop, Restart and Install need
    /// `confirmed`.
    pub async fn workflow_node_action(
        self: &Arc<Self>,
        request: NodeActionRequest,
        sink: Sink<RunEvent>,
    ) -> CmdResult<String> {
        let app = self.clone();
        self.run(async move { wfrun::workflow_node_action(&app, request, sink).await })
            .await
    }

    /// The state of every node of a saved workflow on `host_id`, with the
    /// actions each allows. At most one exec on the host. With `live` it
    /// connects when needed; without it, it never connects (like Watch) and
    /// uses the open connection or what was read last.
    pub async fn workflow_node_states(
        self: &Arc<Self>,
        workflow_id: String,
        host_id: String,
        live: bool,
    ) -> CmdResult<Vec<NodeStateView>> {
        let app = self.clone();
        self.run(async move { wfrun::workflow_node_states(&app, workflow_id, host_id, live).await })
            .await
    }

    /// Reads the root-only details (`fw`, `journal`) of one node now, with
    /// the sudo password typed for its host or the cached one: one exec of
    /// at most 20 s, connecting when needed. Never part of node states or
    /// Watch (ADR-038). Fails with `Unauthorized` when no password is known
    /// or sudo refuses it, `InvalidInput` for a kind the node does not
    /// offer or that is not root-only.
    pub async fn workflow_node_detail_root(
        self: &Arc<Self>,
        request: NodeDetailRequest,
    ) -> CmdResult<NodeDetailView> {
        let app = self.clone();
        self.run(async move { wfrun::workflow_node_detail_root(&app, request).await })
            .await
    }
}
