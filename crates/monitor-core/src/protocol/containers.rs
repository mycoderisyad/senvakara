//! Payload of `containers.list` (MON-IMPL-47): the containers the agent
//! sees through the read-only Docker gate (ADR-044), with their names,
//! state and restarts. Without the gate the list is empty and `gate` says
//! why; per-container resource use still comes from cgroups by id.

use serde::{Deserialize, Serialize};

/// Most containers one answer lists.
pub const MAX_CONTAINERS: usize = 500;

/// Whether the agent can read Docker through the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateState {
    /// Not asked yet since the agent started.
    Starting,
    /// The last list came through the gate.
    Ok,
    /// No gate socket: the gate is not installed or Docker is not there.
    Absent,
    /// The socket is there but the agent's user may not connect to it.
    Denied,
    /// The gate or Docker failed; `detail` says how.
    Failed,
}

/// Answer to `containers.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainersAnswer {
    pub gate: GateState,
    /// One plain sentence for a details line; empty when the gate is ok.
    #[serde(default)]
    pub detail: String,
    /// Sorted by name, at most [`MAX_CONTAINERS`].
    pub containers: Vec<ContainerEntry>,
}

/// One container as Docker lists it, with what the agent saw of its
/// events since it started. Text fields are plain text from Docker: never
/// render them as markup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerEntry {
    /// The full id, 64 hex digits; its first 12 name the container's
    /// series (`container:<id>`).
    pub id: String,
    /// The name without Docker's leading `/`.
    pub name: String,
    pub image: String,
    /// Docker's state: `created`, `running`, `paused`, `restarting`,
    /// `exited`, `removing` or `dead`.
    pub state: String,
    /// Docker's status text, such as `Up 2 hours`.
    #[serde(default)]
    pub status: String,
    /// Unix seconds the container was created.
    #[serde(default)]
    pub created: i64,
    /// The last health status event (`healthy`, `unhealthy`, `starting`),
    /// when the container has a health check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<String>,
    /// Starts after a stop or crash within the last 15 minutes.
    #[serde(default)]
    pub restarts_15m: u32,
    /// Out-of-memory events since the agent started.
    #[serde(default)]
    pub oom_events: u32,
}
