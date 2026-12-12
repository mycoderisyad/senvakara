//! Status window, incidents and maintenance windows of uptime checks
//! (MON-IMPL-43), uptime percentages (for MON-IMPL-45) and heartbeats
//! (MON-IMPL-44), as MONITORING.md §5.2 describes them.
//!
//! Everything here works on [`CheckResult`]s that a check engine (HTTP,
//! TCP, DNS; MON-IMPL-42) or a heartbeat produced. Nothing reads a clock
//! or the network: times are arguments, and every state is serde data that
//! survives a restart.
//!
//! - A [`Tracker`] decides up and down with a [`StatusWindow`] ("N failures
//!   out of the last M checks"), so one lost packet opens no incident, and
//!   opens and closes [`Incident`]s; [`incidents`] runs it over a stream.
//! - A [`MaintenanceWindow`] (once or weekly, UTC) mutes incidents and is
//!   left out of uptime.
//! - [`availability`] measures uptime over a range from stored results;
//!   time without a result counts as no data, which is not up.
//! - A [`Heartbeat`] turns silence beyond its period and grace into a
//!   failed check.

mod availability;
mod heartbeat;
mod maintenance;
mod window;

pub use availability::{availability, Availability};
pub use heartbeat::{Heartbeat, HeartbeatState};
pub use maintenance::MaintenanceWindow;
pub use window::{incidents, Incident, IncidentEvent, Status, StatusWindow, Tracker};

use crate::rules::UnixMs;
use serde::{Deserialize, Serialize};

/// What one check found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    Up,
    /// Failed; `reason` is shown to the user ("connection refused",
    /// "status 502").
    Down {
        reason: String,
    },
    /// The check did not run (the hub was restarting, a check was
    /// skipped). It counts for neither side.
    NotRun {
        reason: String,
    },
}

/// One stored result of an uptime check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub at_ms: UnixMs,
    pub outcome: Outcome,
    /// Time to the answer, when there was one.
    pub response_ms: Option<u32>,
}

impl CheckResult {
    pub fn up(at_ms: UnixMs, response_ms: u32) -> Self {
        Self {
            at_ms,
            outcome: Outcome::Up,
            response_ms: Some(response_ms),
        }
    }

    pub fn down(at_ms: UnixMs, reason: impl Into<String>) -> Self {
        Self {
            at_ms,
            outcome: Outcome::Down {
                reason: reason.into(),
            },
            response_ms: None,
        }
    }

    pub fn not_run(at_ms: UnixMs, reason: impl Into<String>) -> Self {
        Self {
            at_ms,
            outcome: Outcome::NotRun {
                reason: reason.into(),
            },
            response_ms: None,
        }
    }
}
