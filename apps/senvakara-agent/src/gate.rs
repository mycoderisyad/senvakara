//! `senvakara-agent docker-gate`: the read-only Docker gate (ADR-044,
//! MON-SPIKE-03, `MONITORING.md` §5.1).
//!
//! The agent never joins the `docker` group, which Docker's documentation
//! calls root-level. Container names, state, logs, stats and events come
//! through this gate instead: a socket unit of the install module listens on
//! [`SOCKET_PATH`] (mode 0600, the agent's user only: members of the agent's
//! group must not read every container's logs) and starts one gate process
//! per connection (`Accept=yes`), as its own system user that alone holds the
//! `docker` group, with the connection on stdin and stdout.
//!
//! The gate reads one request head itself with strict caps ([`parse_head`]),
//! decides it with the fixed allow-list of [`decide`], writes a request of
//! its own making to Docker's socket, and streams Docker's answer back. The
//! client's bytes are never forwarded: not its head, not a body, not a
//! second request. Everything not on the list, inspect (which holds the
//! container's environment), export, archive and exec included, is answered
//! with 403 and never reaches Docker.
//!
//! The agent's own requests to the gate (container list, logs, events) are
//! made by [`client`], within the same list.

pub mod client;
mod decide;
mod head;
#[cfg(unix)]
mod serve;

#[cfg(unix)]
pub use client::UnixGate;
pub use client::{GateConnect, GateError};
pub use decide::{decide, Decision, Refusal, Upstream, EVENTS};
pub use head::{parse_head, Head, HeadError, MAX_HEAD, MAX_HEADERS};

use std::path::Path;
use std::process::ExitCode;

/// Where the socket unit listens. Not inside the agent's own runtime
/// directory (`/run/senvakara`), which systemd removes whenever the agent
/// stops: the gate's socket must outlive an agent restart.
pub const SOCKET_PATH: &str = "/run/senvakara-gate/docker.sock";

/// Docker Engine's socket, where allowed requests go.
pub const DOCKER_SOCKET: &str = "/var/run/docker.sock";

/// Serves the one connection on stdin and stdout, then exits: 0 when the
/// request was forwarded and the answer streamed, 1 when it was refused or
/// Docker could not be reached, 2 when not started by the socket unit.
///
/// Blocking: returns when Docker ends the answer or the client goes away.
#[cfg(unix)]
pub fn main(docker: &Path) -> ExitCode {
    serve::one_connection(docker)
}

#[cfg(not(unix))]
pub fn main(_docker: &Path) -> ExitCode {
    eprintln!("docker-gate: {}", crate::UNIX_ONLY);
    ExitCode::from(2)
}

#[cfg(test)]
mod tests;
