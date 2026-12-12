//! The hub's notices, as the agent collects them (ADR-057, `docs/API.md`
//! §13.5).
//!
//! The hub runs as its own service and user and cannot write the agent's
//! event log. It keeps its incident and issue notices in `hub.db`; the agent
//! asks for them with `hub.notices.since` on the hub's socket and appends
//! them to its own event log, so the desktop still reads every event with
//! the one cursor of `events.since`. The method is internal: the agent
//! never forwards it from the desktop.

use serde::{Deserialize, Serialize};

use crate::protocol::{Event, Role};

/// Most notices one `hub.notices.since` answer carries.
pub const MAX_NOTICES_PER_PAGE: u32 = 500;

/// Params of `hub.notices.since`: notices after `cursor` (0 for all), at
/// most `limit` (capped at [`MAX_NOTICES_PER_PAGE`]). Asking with a cursor
/// also tells the hub that every notice up to it is stored by the agent,
/// so the hub may forget them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoticesQuery {
    #[serde(default)]
    pub cursor: u64,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

fn default_limit() -> u32 {
    MAX_NOTICES_PER_PAGE
}

/// Answer to `hub.notices.since`, with the hub's roles, which the agent
/// adds to its own in `agent.info`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoticesPage {
    pub notices: Vec<Event>,
    pub next_cursor: u64,
    /// The cursor was past every notice the hub ever gave (its store was
    /// replaced); the page starts at its oldest notice.
    pub cursor_reset: bool,
    pub roles: Vec<Role>,
}
