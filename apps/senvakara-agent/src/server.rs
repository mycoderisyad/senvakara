//! The protocol server (MON-IMPL-34, ADR-044, `docs/API.md` §12).
//!
//! The agent listens on a Unix socket only (`unix.rs`): no TCP port, and
//! the kernel lets in only root and the members of the socket's group. Each
//! connection gets one thread that reads frames (`connection.rs`), and each
//! request one short-lived thread that answers it from the store
//! (`answer.rs`), so a long read can be cancelled while it streams. The
//! connection logic is generic over `Read` and `Write`, so it is tested
//! over an in-memory pipe on any system, and over what answers the
//! requests ([`Responder`]): the agent's [`Context`], or the hub service on
//! its own socket (`crate::hub::HubService`, ADR-057).

mod answer;
mod connection;
#[cfg(test)]
pub(crate) mod peer;
#[cfg(unix)]
mod unix;

pub use connection::{serve_connection, Out, Outcome};
#[cfg(unix)]
pub use unix::{bind, serve};

use std::io::{self, Write};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use senvakara_monitor_core::protocol::{Frame, Request, Role, SecretHash};

use crate::clock::Clock;
use crate::follow::Followers;
use crate::rules::Rules;
use crate::store::Store;

/// What answers the requests of a connection after the handshake.
pub trait Responder: Send + Sync + 'static {
    /// Name and version sent in WELCOME and MISMATCH.
    fn name(&self) -> &str;

    /// Answers `request`. CHUNKs of a streamed answer go through `out`;
    /// the last frame (RESPONSE, ERROR or END) is returned for the caller
    /// to send.
    ///
    /// Fails only when a frame cannot be written, that is when the peer is
    /// gone.
    fn respond<W: Write>(
        &self,
        id: u32,
        request: Request,
        cancel: &AtomicBool,
        out: &Out<W>,
    ) -> io::Result<Frame>;
}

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
    /// Hash of the per-host secret; without it every write is refused.
    pub secret: Option<SecretHash>,
    /// The rules of the collector role (MON-IMPL-37).
    pub rules: Option<Arc<Rules>>,
    /// The log followers of the collector role (MON-IMPL-36).
    pub follow: Option<Arc<Followers>>,
    /// The way to the hub service, whose roles run in their own unit
    /// (ADR-057); `hub.*` requests are forwarded there.
    pub hub: Option<Arc<crate::hub::HubLink>>,
    /// The containers seen through the Docker gate, when the collector
    /// role is on (MON-IMPL-47).
    pub containers: Option<Arc<crate::collect::ContainerWatch>>,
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
            secret: None,
            rules: None,
            follow: None,
            hub: None,
            containers: None,
        }
    }

    pub fn with_secret(mut self, secret: SecretHash) -> Self {
        self.secret = Some(secret);
        self
    }

    pub fn with_rules(mut self, rules: Arc<Rules>) -> Self {
        self.rules = Some(rules);
        self
    }

    pub fn with_follow(mut self, follow: Arc<Followers>) -> Self {
        self.follow = Some(follow);
        self
    }

    pub fn with_containers(mut self, containers: Arc<crate::collect::ContainerWatch>) -> Self {
        self.containers = Some(containers);
        self
    }

    pub fn with_hub(mut self, hub: Arc<crate::hub::HubLink>) -> Self {
        self.hub = Some(hub);
        self
    }
}

impl Responder for Context {
    fn name(&self) -> &str {
        &self.agent_name
    }

    fn respond<W: Write>(
        &self,
        id: u32,
        request: Request,
        cancel: &AtomicBool,
        out: &Out<W>,
    ) -> io::Result<Frame> {
        answer::answer(self, id, request, cancel, out)
    }
}

#[cfg(test)]
mod tests;
