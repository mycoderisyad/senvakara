//! Which host is the hub and where it stands: not set up, no agent, no
//! hub role, ready, outdated or unreachable, with one sentence that names
//! the next step.

use std::sync::Arc;

use senvakara_storage::HubRecord;
use serde::Serialize;

use super::setup::HubOptions;
use super::{chosen, forget, invalid};
use crate::monitoring::agent::{self, AgentState, AgentStatus};
use crate::monitoring::connections::now_ms;
use crate::state::{db_err, CmdResult};
use crate::App;

/// Where the hub stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HubState {
    /// No host was chosen as the hub.
    NotSetUp,
    /// The chosen host has no agent: install it, then the hub.
    NoAgent,
    /// The agent answers without a hub role: run the hub setup.
    NoHubRoles,
    /// The agent answers with at least one hub role.
    Ready,
    /// It answers but is older than the agent this app ships.
    Outdated,
    /// It cannot be reached now; the sentence says why.
    Unreachable,
}

/// The hub as the Set up monitoring screen and the Uptime and Errors tabs
/// show it. Holds no secret.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HubStatus {
    pub host_id: Option<String>,
    pub host_name: Option<String>,
    pub state: HubState,
    /// `hub_uptime`, `hub_errors` (and `collector`) as the agent said.
    pub roles: Vec<String>,
    pub uptime: bool,
    pub errors: bool,
    pub version: Option<String>,
    pub reachable: bool,
    /// One plain sentence with the next step.
    pub sentence: String,
    /// Where the intake is published, for DSNs and heartbeat URLs.
    pub public_url: Option<String>,
    /// The settings the hub was last set up with from this app.
    pub options: Option<HubOptions>,
    /// Whether the host's write secret is saved, so checks, projects and
    /// issues can be changed.
    pub secret_saved: bool,
    pub checked_at_ms: i64,
}

/// The status of the hub `record` whose agent is as `agent` says.
pub(crate) fn describe(
    record: Option<&HubRecord>,
    host_name: Option<String>,
    agent: Option<&AgentStatus>,
) -> HubStatus {
    let mut status = HubStatus {
        host_id: record.map(|r| r.host_id.clone()),
        host_name: host_name.clone(),
        state: HubState::NotSetUp,
        roles: Vec::new(),
        uptime: false,
        errors: false,
        version: None,
        reachable: false,
        sentence: "No hub is set up: choose the host that runs it, then press Set up the hub"
            .into(),
        public_url: record.and_then(|r| r.public_url.clone()),
        options: record
            .and_then(|r| r.options_json.as_deref())
            .and_then(|json| serde_json::from_str(json).ok()),
        secret_saved: false,
        checked_at_ms: now_ms(),
    };
    let (Some(record), Some(agent)) = (record, agent) else {
        return status;
    };
    let name = host_name.unwrap_or_else(|| record.host_id.clone());
    status.roles = agent.roles.clone();
    status.uptime = agent.roles.iter().any(|r| r == "hub_uptime");
    status.errors = agent.roles.iter().any(|r| r == "hub_errors");
    status.version = agent.version.clone();
    status.secret_saved = agent.secret_saved;
    status.checked_at_ms = agent.checked_at_ms;
    let hub = status.uptime || status.errors;
    (status.state, status.sentence) = match agent.state {
        AgentState::NotInstalled => (
            HubState::NoAgent,
            format!("The agent is not installed on {name}: install it, then set the hub up"),
        ),
        AgentState::Unreachable => (
            HubState::Unreachable,
            format!("The hub on {name} cannot be reached: {}", agent.sentence),
        ),
        AgentState::Outdated => (HubState::Outdated, agent.sentence.clone()),
        AgentState::Installed if !hub => (
            HubState::NoHubRoles,
            format!("The agent on {name} answers, but it is not a hub yet: run the hub setup"),
        ),
        AgentState::Installed => {
            let roles = match (status.uptime, status.errors) {
                (true, true) => "uptime checks and error intake",
                (true, false) => "uptime checks",
                _ => "error intake",
            };
            (
                HubState::Ready,
                format!("The hub on {name} answers with {roles}"),
            )
        }
    };
    status.reachable = matches!(
        status.state,
        HubState::Ready | HubState::NoHubRoles | HubState::Outdated
    ) && agent.route.is_some();
    status
}

/// Checks a public address the user typed: `https://` or `http://`, a
/// host, no user, path, query or space.
pub(crate) fn public_url_problem(url: &str) -> Option<&'static str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let Some(rest) = rest else {
        return Some(
            "Give the hub's public address with https://, such as https://hub.example.org",
        );
    };
    let host = rest.trim_end_matches('/');
    let ok = |c: char| c.is_ascii_alphanumeric() || "-.:[]".contains(c);
    if host.is_empty() || host.len() > 260 || !host.chars().all(ok) {
        return Some("Give only the address, such as https://hub.example.org, without a path");
    }
    None
}

impl App {
    /// The hub: which host, its roles, version and whether it answers,
    /// with one sentence. Dials the hub's host only when it was not
    /// checked within ten minutes or `force` is set; never prompts.
    pub async fn monitoring_hub_status(self: &Arc<Self>, force: bool) -> CmdResult<HubStatus> {
        let app = self.clone();
        self.run(async move {
            let record = chosen(&app)?;
            let Some(hub) = record.as_ref() else {
                return Ok(describe(None, None, None));
            };
            let host_name = app
                .state
                .db
                .lock()
                .unwrap()
                .get_host(&hub.host_id)
                .ok()
                .map(|h| h.display_name);
            let agent = match agent::reach(&app, &hub.host_id, force).await {
                Ok(_) => agent::cached(&app, &hub.host_id),
                Err(status) => Some(*status),
            };
            Ok(describe(record.as_ref(), host_name, agent.as_ref()))
        })
        .await
    }

    /// Makes `host_id` the hub of this installation. Choosing another host
    /// forgets the previous hub's address, settings and check links.
    pub fn monitoring_hub_choose(&self, host_id: String) -> CmdResult<()> {
        self.state
            .db
            .lock()
            .unwrap()
            .save_hub(&host_id, now_ms())
            .map_err(|e| db_err("monitoring hub", e))?;
        forget(self);
        Ok(())
    }

    /// Forgets which host is the hub, without touching the host.
    pub fn monitoring_hub_forget(&self) -> CmdResult<()> {
        self.state
            .db
            .lock()
            .unwrap()
            .delete_hub()
            .map_err(|e| db_err("monitoring hub", e))?;
        forget(self);
        Ok(())
    }

    /// Keeps where the hub's intake is published (`https://hub.example.org`),
    /// which DSNs and heartbeat URLs are written with; `None` forgets it.
    pub fn monitoring_hub_set_public_url(&self, url: Option<String>) -> CmdResult<()> {
        let url = url
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty());
        if let Some(problem) = url.as_deref().and_then(public_url_problem) {
            return Err(invalid(problem));
        }
        self.state
            .db
            .lock()
            .unwrap()
            .save_hub_public_url(url.as_deref())
            .map_err(|e| db_err("monitoring hub", e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> HubRecord {
        HubRecord {
            host_id: "h1".into(),
            chosen_ms: 1,
            public_url: Some("https://hub.example.org".into()),
            options_json: None,
        }
    }

    fn agent(state: AgentState, roles: &[&str]) -> AgentStatus {
        AgentStatus {
            host_id: "h1".into(),
            state,
            version: Some("0.5.0".into()),
            offered: "0.5.0".into(),
            sentence: "Sign in to web first".into(),
            roles: roles.iter().map(|r| r.to_string()).collect(),
            secret_saved: true,
            route: (state != AgentState::Unreachable).then(|| "socket".into()),
            rules_on_host: 0,
            rules_unsupported: Vec::new(),
            rules_note: None,
            checked_at_ms: 5,
        }
    }

    #[test]
    fn each_state_of_the_hub_names_its_next_step() {
        let none = describe(None, None, None);
        assert_eq!(none.state, HubState::NotSetUp);
        let name = Some("vps".to_string());
        let r = record();
        let ready = describe(
            Some(&r),
            name.clone(),
            Some(&agent(AgentState::Installed, &["collector", "hub_errors"])),
        );
        assert_eq!(ready.state, HubState::Ready);
        assert!(ready.errors && !ready.uptime && ready.reachable);
        assert!(
            ready.sentence.contains("error intake"),
            "{}",
            ready.sentence
        );
        let plain = describe(
            Some(&r),
            name.clone(),
            Some(&agent(AgentState::Installed, &["collector"])),
        );
        assert_eq!(plain.state, HubState::NoHubRoles);
        assert!(plain.sentence.contains("run the hub setup"));
        let away = describe(
            Some(&r),
            name.clone(),
            Some(&agent(AgentState::Unreachable, &[])),
        );
        assert_eq!(away.state, HubState::Unreachable);
        assert!(!away.reachable);
        assert!(away.sentence.ends_with("Sign in to web first"));
        let missing = describe(Some(&r), name, Some(&agent(AgentState::NotInstalled, &[])));
        assert_eq!(missing.state, HubState::NoAgent);
    }

    #[test]
    fn a_public_address_is_only_a_scheme_and_a_host() {
        assert_eq!(public_url_problem("https://hub.example.org"), None);
        assert_eq!(public_url_problem("http://192.0.2.7:8790"), None);
        for bad in [
            "hub.example.org",
            "https://",
            "https://hub.example.org/api",
            "https://user@hub.example.org",
            "javascript:alert(1)",
        ] {
            assert!(public_url_problem(bad).is_some(), "{bad}");
        }
    }
}
