//! The protocol server (MON-IMPL-34, ADR-044, `docs/API.md` §12).
//!
//! The agent listens on a Unix socket only (`unix.rs`): no TCP port, and
//! the kernel lets in only root and the members of the socket's group. Each
//! connection gets one thread that reads frames (`connection.rs`), and each
//! request one short-lived thread that answers it from the store
//! (`answer.rs`), so a long read can be cancelled while it streams. The
//! connection logic is generic over `Read` and `Write`, so it is tested
//! over an in-memory pipe on any system.

mod answer;
mod connection;
#[cfg(unix)]
mod unix;

pub use connection::{serve_connection, Outcome};
#[cfg(unix)]
pub use unix::{bind, serve};

use std::sync::{Arc, Mutex};

use senvakara_monitor_core::protocol::Role;

use crate::clock::Clock;
use crate::store::Store;

/// Everything a request may need, shared by every connection.
pub struct Context {
    pub store: Arc<Mutex<Store>>,
    pub clock: Arc<dyn Clock>,
    /// Unix time the agent started, for its uptime.
    pub started_at: i64,
    pub roles: Vec<Role>,
    pub sample_interval_secs: u32,
    /// Name and version sent in WELCOME and MISMATCH.
    pub agent_name: String,
    /// The hub, when a hub role is on (`docs/API.md` §13).
    pub hub: Option<Arc<crate::hub::Hub>>,
}

impl Context {
    pub fn new(store: Arc<Mutex<Store>>, clock: Arc<dyn Clock>, roles: Vec<Role>) -> Self {
        let sample_interval_secs = store.lock().unwrap().options().sample_interval_secs;
        Self {
            started_at: clock.now(),
            store,
            clock,
            roles,
            sample_interval_secs,
            agent_name: crate::agent_name(),
            hub: None,
        }
    }
}

#[cfg(test)]
mod tests;
