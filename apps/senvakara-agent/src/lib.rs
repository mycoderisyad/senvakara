//! The Senvakara agent (MON-IMPL-34, ADR-044, `MONITORING.md` §5.1).
//!
//! One binary per monitored Linux host, running as an unprivileged system
//! user. It keeps a metrics store with tiers, rolls it up and prunes it to a
//! disk cap, and answers the desktop over a Unix socket that the desktop
//! reaches through the host's SSH connection. It opens no TCP port and never
//! connects out. On a hub host the same binary also runs the hub service
//! (`senvakara-agent hub`, [`hub`], ADR-057) as another user in its own
//! unit; the agent forwards the desktop's hub requests to it.
//!
//! The library holds everything; `main.rs` only calls [`cli::main`]. The
//! store, configuration and protocol logic build and are tested on any
//! system; the socket server, the `query` relay and `run` are Linux only
//! and say so elsewhere.

pub mod cli;
pub mod clock;
pub mod collect;
pub mod collector;
pub mod config;
pub mod follow;
pub mod gate;
pub mod hub;
pub mod query;
pub mod rules;
pub mod run;
pub mod server;
pub mod store;

/// What `run` and `query` say on a system without Unix sockets.
pub const UNIX_ONLY: &str = "the agent serves a Unix socket and runs on Linux only";

/// Name and version sent in the handshake and printed by `version`.
pub fn agent_name() -> String {
    format!("senvakara-agent {}", env!("CARGO_PKG_VERSION"))
}

/// One line of the agent's log. systemd sends stderr to the journal.
#[cfg(unix)]
pub(crate) fn log(message: impl std::fmt::Display) {
    eprintln!("{message}");
}
