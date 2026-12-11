//! What the UI calls for the host agent (MON-IMPL-40).

use std::collections::HashMap;
use std::sync::Arc;

use senvakara_adapters_ssh::Secret;

use super::history::{history, HistoryScope, HistoryView};
use super::setup::{self, AgentOptions, AgentRun};
use super::sync::sync_host;
use super::{reach, state, AgentStatus};
use crate::flow::FlowEvent;
use crate::sink::Sink;
use crate::state::CmdResult;
use crate::wfrun::RunEvent;
use crate::App;

/// The status of `host_id` with the rule counts of its last sync.
fn with_rules(app: &App, mut status: AgentStatus) -> AgentStatus {
    let hosts = state(app).hosts.lock().unwrap();
    if let Some(entry) = hosts.get(&status.host_id) {
        status.rules_on_host = entry.status.rules_on_host;
        status.rules_unsupported = entry.status.rules_unsupported.clone();
        status.rules_note = entry.status.rules_note.clone();
    }
    status
}

impl App {
    /// The agent of each host: not installed, installed, outdated or
    /// unreachable, with one sentence. Uses what is known and dials only a
    /// host not checked within ten minutes or whose SSH connection changed;
    /// a host that would need the user is not connected (its sentence says
    /// so).
    pub async fn monitoring_agent_status(
        self: &Arc<Self>,
        host_ids: Vec<String>,
    ) -> CmdResult<Vec<AgentStatus>> {
        let app = self.clone();
        self.run(async move {
            let mut out = Vec::new();
            for host_id in host_ids {
                let status = match reach(&app, &host_id, false).await {
                    Ok(_) => super::cached(&app, &host_id),
                    Err(status) => Some(*status),
                };
                if let Some(status) = status {
                    out.push(with_rules(&app, status));
                }
            }
            Ok(out)
        })
        .await
    }

    /// Asks `host_id`'s agent again now: dials, sends the app's rules and
    /// reads what it recorded since the last time.
    pub async fn monitoring_agent_check(
        self: &Arc<Self>,
        host_id: String,
    ) -> CmdResult<AgentStatus> {
        let app = self.clone();
        self.run(async move {
            Ok(match sync_host(&app, &host_id, true).await {
                Ok(status) => status,
                Err(status) => *status,
            })
        })
        .await
    }

    /// History of `signals` of `scope` between `from` and `to` (Unix
    /// seconds, at most 180 days), from the host's agent, each series
    /// thinned to at most `max_points`. Without an answering agent the
    /// view is empty and `unavailable` says why.
    pub async fn monitoring_history(
        self: &Arc<Self>,
        scope: HistoryScope,
        signals: Vec<String>,
        from: i64,
        to: i64,
        max_points: usize,
    ) -> CmdResult<HistoryView> {
        let app = self.clone();
        self.run(async move { history(&app, scope, signals, from, to, max_points).await })
            .await
    }

    /// Installs or updates the agent on each host as a workflow run per
    /// host; events of every run go to `sink`. Makes the host's write
    /// secret when it has none (kept in Credential Manager only).
    pub async fn monitoring_agent_install(
        self: &Arc<Self>,
        host_ids: Vec<String>,
        options: AgentOptions,
        sudo: Option<Secret>,
        sudo_by_host: HashMap<String, Secret>,
        sink: Sink<RunEvent>,
    ) -> CmdResult<Vec<AgentRun>> {
        let app = self.clone();
        self.run(
            async move { setup::install(&app, host_ids, options, sudo, sudo_by_host, sink).await },
        )
        .await
    }

    /// Removes the agent from `host_id` (its data stays on the host; the
    /// run's last line says where). Once it succeeded, the write secret and
    /// the agent's record are forgotten.
    pub async fn monitoring_agent_remove(
        self: &Arc<Self>,
        host_id: String,
        sudo: Option<Secret>,
        sink: Sink<FlowEvent>,
    ) -> CmdResult<AgentRun> {
        let app = self.clone();
        self.run(async move { setup::remove(&app, &host_id, sudo, sink).await })
            .await
    }

    /// Forgets `host_id`'s write secret and what is known of its agent,
    /// without touching the host (for an agent removed by hand).
    pub fn monitoring_agent_forget(&self, host_id: String) -> CmdResult<()> {
        setup::forget(self, &host_id)
    }
}
