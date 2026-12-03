//! Node states on the canvas (ADR-038, WF-PROD-29), read through the health plumbing of
//! ADR-033 and ADR-034: `workflow_node_states` for one host at a time, at most one call per host
//! in flight (an ask while one runs is kept and made once it ends). Asked when the Workflows
//! section opens and the host's states are older than 5 minutes, when a node is selected and its
//! host's states are older than 30 seconds, after a run or a node action ends and in Watch
//! rounds, all without connecting (`live = false`: an open connection or what was read last);
//! only Refresh in the Service section connects. No timer of its own: Watch keeps the only one.
//! The result stays in memory; a node that has a health check also feeds the health map, so the
//! Service section and the upstream marks read the same answer.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use senvakara_app::workflow::{
    BindKind, Binding, Executor, Health, HealthReason, HealthState, Node,
};
use senvakara_app::{NodeState, NodeStateView, Workflow};

use super::live::{now_ms, Line};
use super::node_state::{state_mark, state_shows, system_name};
use super::service::service_host;
use super::view::target_of;
use crate::App;

/// States older than this are asked again when the section opens.
pub const OPEN_STALE: Duration = Duration::from_secs(5 * 60);
/// States older than this are asked again when one of the host's nodes is selected.
pub const SELECT_STALE: Duration = Duration::from_secs(30);

/// Whether states read at `at` (never: `None`) are older than `max`.
pub fn stale(at: Option<Instant>, max: Duration) -> bool {
    at.is_none_or(|at| at.elapsed() >= max)
}

/// The health a node state stands for, for the Service section and the upstream marks; `None`
/// when the node was never checked.
pub fn health_of(view: &NodeStateView) -> Option<Health> {
    view.checked_at?;
    let (state, reason) = match view.state {
        NodeState::Running | NodeState::Misconfigured => (HealthState::Running, None),
        NodeState::Degraded => (HealthState::Degraded, None),
        NodeState::Stopped => (HealthState::Stopped, None),
        NodeState::NotInstalled => (HealthState::Stopped, Some(HealthReason::Absent)),
        NodeState::Failed => (HealthState::Stopped, Some(HealthReason::Failed)),
        NodeState::Unknown | NodeState::Unsupported => (HealthState::Unknown, None),
    };
    Some(Health {
        state,
        detail: view.detail.clone(),
        reason,
    })
}

/// The SSH host an action node runs on, whatever its module: every script node has a state.
pub(super) fn state_host(wf: &Workflow, node: &Node) -> Option<String> {
    let module = senvakara_app::catalog().get(&node.module)?;
    if module.manifest.executor != Executor::SshScript {
        return None;
    }
    match target_of(wf, &node.id)?.binding.as_ref()? {
        Binding::Host { host_id } => Some(host_id.clone()),
        _ => None,
    }
}

/// The SSH host whose states hold node `node`'s details: the host an action node runs on, or the
/// one a host node stands for (its resources arrive with the states of that host, WF-PROD-33).
pub(super) fn states_host(wf: &Workflow, node: &Node) -> Option<String> {
    state_host(wf, node).or_else(|| {
        let module = senvakara_app::catalog().get(&node.module)?;
        match (module.manifest.binds, node.binding.as_ref()) {
            (Some(BindKind::Host), Some(Binding::Host { host_id })) => Some(host_id.clone()),
            _ => None,
        }
    })
}

impl App {
    /// The hosts that run a script node of the open workflow, once each, in node order.
    fn workflows_state_hosts(&self) -> Vec<String> {
        let open = self.wf.open.borrow();
        let Some(o) = open.as_ref() else {
            return Vec::new();
        };
        let mut hosts: Vec<String> = Vec::new();
        for host in o.graph.nodes.iter().filter_map(|n| state_host(&o.graph, n)) {
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        hosts
    }

    /// Asks the states of the open workflow's hosts without connecting: those older than 5
    /// minutes (the section opened), or all of them after a run or an action (`all`).
    pub(super) fn workflows_health_auto(self: &Rc<Self>, all: bool) {
        for host in self.workflows_state_hosts() {
            let at = self.wf.states_at.borrow().get(&host).copied();
            if all || stale(at, OPEN_STALE) {
                self.workflows_health_check(host, false);
            }
        }
    }

    /// A node was selected: its host's states are asked again when older than 30 seconds.
    pub(super) fn workflows_states_on_select(self: &Rc<Self>) {
        let selected = self.workflows_selected();
        let host = {
            let open = self.wf.open.borrow();
            open.as_ref().and_then(|o| {
                o.graph
                    .node(&selected)
                    .and_then(|n| states_host(&o.graph, n))
            })
        };
        let Some(host) = host else { return };
        let at = self.wf.states_at.borrow().get(&host).copied();
        if stale(at, SELECT_STALE) {
            self.workflows_health_check(host, false);
        }
    }

    /// Asks the states of the open workflow's nodes on `host`. With `connect` (Refresh) it
    /// connects when needed; otherwise it uses the open connection or what was read last.
    pub(super) fn workflows_health_check(self: &Rc<Self>, host: String, connect: bool) {
        let Some((id, name, graph)) = self
            .wf
            .open
            .borrow()
            .as_ref()
            .map(|o| (o.id.clone(), o.name.clone(), o.graph.clone()))
        else {
            return;
        };
        // A health check runs health.sh from the node, which may be an imported script (ADR-040):
        // no check, from the section, a watch round or a button, before the scripts are read.
        if super::review::unreviewed_nodes(&graph) > 0 {
            return;
        }
        if !self.wf.health_busy.borrow_mut().insert(host.clone()) {
            // One call per host at a time: this ask is made once the running one ends.
            self.wf.states_again.borrow_mut().insert(host);
            return;
        }
        // The backend reads the saved workflow: write pending edits first.
        self.wf.save_timer.stop();
        let _ = self.backend.workflow_save(Some(id.clone()), name, &graph);
        self.workflows_fill_inspector(false);
        let backend = self.backend.clone();
        let host_id = host.clone();
        let asked = id.clone();
        self.run(
            async move { backend.workflow_node_states(asked, host_id, connect).await },
            move |app, result| app.workflows_states_arrived(&id, host, result),
        );
    }

    fn workflows_states_arrived(
        self: &Rc<Self>,
        workflow_id: &str,
        host: String,
        result: senvakara_app::CmdResult<Vec<NodeStateView>>,
    ) {
        self.wf.health_busy.borrow_mut().remove(&host);
        // Another workflow was opened meanwhile: this answer is about nothing on screen.
        if self.wf.open.borrow().as_ref().map(|o| o.id.as_str()) != Some(workflow_id) {
            self.wf.states_again.borrow_mut().remove(&host);
            return;
        }
        let now = Instant::now();
        self.wf.states_at.borrow_mut().insert(host.clone(), now);
        match result {
            Ok(list) => {
                let at = now_ms();
                let catalog = senvakara_app::catalog();
                let checked: HashMap<String, bool> = match self.wf.open.borrow().as_ref() {
                    Some(o) => o
                        .graph
                        .nodes
                        .iter()
                        .map(|n| {
                            let health = catalog.get(&n.module).is_some_and(|m| m.has_health());
                            (n.id.clone(), health)
                        })
                        .collect(),
                    None => HashMap::new(),
                };
                let mut states = self.wf.states.borrow_mut();
                let mut health = self.wf.health.borrow_mut();
                for view in list {
                    if checked.get(&view.node_id).copied().unwrap_or(false) {
                        if let Some(h) = health_of(&view) {
                            health.insert(view.node_id.clone(), (h, now));
                        }
                    }
                    states.insert(view.node_id.clone(), (view, at));
                }
            }
            Err(error) => {
                let text = crate::inventory::friendly(&error);
                let nodes: Vec<String> = self
                    .wf
                    .open
                    .borrow()
                    .as_ref()
                    .map(|o| {
                        o.graph
                            .nodes
                            .iter()
                            .filter(|n| service_host(&o.graph, n).as_deref() == Some(host.as_str()))
                            .map(|n| n.id.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                let mut health = self.wf.health.borrow_mut();
                for node in nodes {
                    let h = Health::unknown(format!("not checked: {text}"));
                    health.insert(node, (h, now));
                }
            }
        }
        // The states call may have read the host's system for the first time.
        self.workflows_facts_reload(&host);
        self.workflows_health_changed();
        self.workflows_palette();
        self.workflows_refresh(false);
        if self.wf.states_again.borrow_mut().remove(&host) {
            self.workflows_health_check(host, false);
        }
    }

    /// What is known of the open workflow's node states is about another workflow now.
    pub(super) fn workflows_states_clear(&self) {
        self.wf.states.borrow_mut().clear();
        self.wf.states_at.borrow_mut().clear();
        self.wf.states_again.borrow_mut().clear();
        // What was read on demand or fetched for the old workflow goes with it.
        self.workflows_live_forget();
        self.workflows_io_forget();
    }

    /// The last state of node `id`, with when it arrived (milliseconds since the Unix epoch).
    pub(super) fn workflows_node_state(&self, id: &str) -> Option<(NodeStateView, u64)> {
        self.wf.states.borrow().get(id).cloned()
    }

    /// The short name of the system `host` runs ("Fedora 41"), from its facts.
    pub(super) fn workflows_system_of(&self, host: Option<&str>) -> String {
        host.and_then(|h| self.wf.facts.borrow().get(h).map(|f| system_name(&f.facts)))
            .unwrap_or_else(|| "this system".into())
    }

    /// The status line node `id` of `wf` has from its state, when its state says something.
    pub(super) fn workflows_state_line(&self, wf: &Workflow, id: &str) -> Option<Line> {
        let (view, _) = self.workflows_node_state(id)?;
        if !state_shows(view.state, view.checked_at.is_some()) {
            return None;
        }
        let host = wf.node(id).and_then(|n| state_host(wf, n));
        let (tone, word) = state_mark(view.state, &self.workflows_system_of(host.as_deref()));
        Some((tone.to_string(), word))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(state: NodeState, checked: bool) -> NodeStateView {
        NodeStateView {
            node_id: "n2".into(),
            state,
            detail: "nginx is active".into(),
            checked_at: checked.then_some(1_764_770_712_000),
            actions: Vec::new(),
            details: Vec::new(),
            summary: None,
        }
    }

    #[test]
    fn states_are_asked_again_only_once_they_are_old() {
        assert!(stale(None, SELECT_STALE));
        assert!(!stale(Some(Instant::now()), SELECT_STALE));
        assert!(!stale(Some(Instant::now()), OPEN_STALE));
        assert!(stale(Some(Instant::now()), Duration::ZERO));
    }

    #[test]
    fn a_node_state_stands_for_the_health_the_service_section_reads() {
        assert_eq!(health_of(&view(NodeState::Running, false)), None);
        let running = health_of(&view(NodeState::Misconfigured, true)).unwrap();
        assert_eq!(running.state, HealthState::Running);
        let absent = health_of(&view(NodeState::NotInstalled, true)).unwrap();
        assert_eq!(
            (absent.state, absent.reason),
            (HealthState::Stopped, Some(HealthReason::Absent))
        );
        let failed = health_of(&view(NodeState::Failed, true)).unwrap();
        assert_eq!(failed.reason, Some(HealthReason::Failed));
        assert_eq!(
            health_of(&view(NodeState::Unsupported, true))
                .unwrap()
                .state,
            HealthState::Unknown
        );
    }
}
