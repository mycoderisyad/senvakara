//! What a node on a host is doing now, and what the user can do to it
//! (ADR-038). [`derive_state`] reads the host's facts, the node's last
//! health result and its last check into one [`NodeState`];
//! [`actions_for`] says which node actions that state allows. Pure: the
//! app gathers the inputs and runs the actions.

use crate::facts::HostFacts;
use crate::health::{Health, HealthReason, HealthState};
use crate::module::{Executor, Module, Permission};
use crate::risk::{risk, Action, Risk};
use serde::{Deserialize, Serialize};

/// Seconds a Test after Start or Restart waits for the service to run.
pub const SERVICE_TEST_WAIT_SECS: u32 = 30;

/// Where a node stands on its host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeState {
    /// Its package, unit or compose project is not on the host.
    NotInstalled,
    Running,
    /// Up, but not fully (a port is silent, still starting).
    Degraded,
    Stopped,
    /// systemd reports the unit failed.
    Failed,
    /// Running, but the last check said an apply would change something.
    Misconfigured,
    /// Not checked yet, or the check could not tell.
    Unknown,
    /// The host's system is not one the module supports.
    Unsupported,
}

impl NodeState {
    /// The stored and JSON name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::Running => "running",
            Self::Degraded => "degraded",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Misconfigured => "misconfigured",
            Self::Unknown => "unknown",
            Self::Unsupported => "unsupported",
        }
    }

    /// The words a node card shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::NotInstalled => "Not installed",
            Self::Running => "Running",
            Self::Degraded => "Degraded",
            Self::Stopped => "Stopped",
            Self::Failed => "Failed",
            Self::Misconfigured => "Misconfigured",
            Self::Unknown => "Unknown",
            Self::Unsupported => "Unsupported",
        }
    }
}

/// What the node's last `check.sh` said (a dry run, or the check before an
/// apply).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckVerdict {
    /// Exit 10: an apply would change something.
    WillChange,
    /// Exit 0: nothing to do.
    UpToDate,
}

/// The state of a node of `module` on a host with `facts` (if known), from
/// its last `health` result and `last_check`, with a sentence saying why.
pub fn derive_state(
    facts: Option<&HostFacts>,
    module: &Module,
    health: Option<&Health>,
    last_check: Option<CheckVerdict>,
) -> (NodeState, String) {
    let m = &module.manifest;
    if let Some((id, version)) = facts.and_then(HostFacts::os) {
        if !m.supports_os(id, version) {
            return (
                NodeState::Unsupported,
                format!(
                    "{} is written for {}; this host runs {id} {version}",
                    m.name,
                    m.os_text()
                ),
            );
        }
    }
    let Some(health) = health else {
        let why = if module.has_health() {
            "not checked yet"
        } else {
            "this node has no health check"
        };
        return (NodeState::Unknown, why.into());
    };
    let detail = health.detail.clone();
    let state = match (health.reason, health.state) {
        (Some(HealthReason::Absent), _) => NodeState::NotInstalled,
        (Some(HealthReason::Failed), _) => NodeState::Failed,
        (None, HealthState::Running) if last_check == Some(CheckVerdict::WillChange) => {
            return (
                NodeState::Misconfigured,
                format!("{detail}; the last check says an apply would change its settings"),
            );
        }
        (None, HealthState::Running) => NodeState::Running,
        (None, HealthState::Degraded) => NodeState::Degraded,
        (None, HealthState::Stopped) => NodeState::Stopped,
        (None, HealthState::Unknown) => NodeState::Unknown,
    };
    (state, detail)
}

/// Something the user can do to one node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeAction {
    /// Apply the node alone (a run of this node only).
    Install,
    Start,
    Stop,
    Restart,
    /// Run its `health.sh` now, as the signed-in user.
    Test,
}

impl NodeAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Test => "test",
        }
    }

    /// Whether it changes the service through `[service]` with a fixed
    /// root script.
    pub fn controls_service(self) -> bool {
        matches!(self, Self::Start | Self::Stop | Self::Restart)
    }
}

/// One action as a node card offers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActionSpec {
    pub action: NodeAction,
    pub label: &'static str,
    pub risk: Risk,
    /// It runs as root, so it needs the host's sudo password.
    pub needs_root: bool,
    /// The caller must pass `confirmed` (the user said yes to it).
    pub confirm: bool,
    pub enabled: bool,
    /// Why it is not enabled, as a short sentence.
    pub reason: Option<String>,
}

const NOT_SUPPORTED: &str = "This host's system is not supported.";
const INSTALL_FIRST: &str = "Install it first.";
const ALREADY_RUNNING: &str = "It is already running.";
const NOT_RUNNING: &str = "It is not running.";
const START_INSTEAD: &str = "It is not running; start it instead.";

/// The actions a node of `module` offers in `state`, in the order a card
/// shows them. Start, Stop and Restart appear only for a module with a
/// `[service]`, Install only for one that applies something, Test only for
/// one with `health.sh`.
pub fn actions_for(state: NodeState, module: &Module) -> Vec<ActionSpec> {
    use NodeState::*;
    let m = &module.manifest;
    let mut out = Vec::new();
    let spec =
        |action: NodeAction, label, risk_action: Option<Action>, root, blocked: Option<&str>| {
            ActionSpec {
                action,
                label,
                risk: risk_action.map_or(Risk::Low, |a| risk(module, a).level),
                needs_root: root,
                confirm: matches!(
                    action,
                    NodeAction::Install | NodeAction::Stop | NodeAction::Restart
                ),
                enabled: blocked.is_none(),
                reason: blocked.map(str::to_string),
            }
        };
    let unsupported = (state == Unsupported).then_some(NOT_SUPPORTED);

    let applies = m.executor == Executor::SshScript
        && !module.is_monitor()
        && (m.user_scripts || module.files.contains_key("apply.sh"));
    if applies {
        let label = match state {
            NotInstalled => "Install",
            Misconfigured => "Apply settings",
            _ => "Apply again",
        };
        let root = m.needs.contains(&Permission::Root);
        out.push(spec(
            NodeAction::Install,
            label,
            Some(Action::Apply),
            root,
            unsupported,
        ));
    }
    if m.service.is_some() {
        let start = match state {
            Unsupported => Some(NOT_SUPPORTED),
            NotInstalled => Some(INSTALL_FIRST),
            Running | Degraded | Misconfigured => Some(ALREADY_RUNNING),
            Stopped | Failed | Unknown => None,
        };
        let stop = match state {
            Unsupported => Some(NOT_SUPPORTED),
            NotInstalled => Some(INSTALL_FIRST),
            Stopped | Failed => Some(NOT_RUNNING),
            Running | Degraded | Misconfigured | Unknown => None,
        };
        let restart = match state {
            Unsupported => Some(NOT_SUPPORTED),
            NotInstalled => Some(INSTALL_FIRST),
            Stopped => Some(START_INSTEAD),
            Running | Degraded | Misconfigured | Failed | Unknown => None,
        };
        out.push(spec(
            NodeAction::Start,
            "Start",
            Some(Action::Start),
            true,
            start,
        ));
        out.push(spec(
            NodeAction::Stop,
            "Stop",
            Some(Action::Stop),
            true,
            stop,
        ));
        out.push(spec(
            NodeAction::Restart,
            "Restart",
            Some(Action::Restart),
            true,
            restart,
        ));
    }
    if module.has_health() {
        out.push(spec(NodeAction::Test, "Test", None, false, unsupported));
    }
    out
}

#[cfg(test)]
mod tests;
