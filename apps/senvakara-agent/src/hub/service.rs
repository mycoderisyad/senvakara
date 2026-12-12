//! `senvakara-agent hub`: the hub roles as their own service (ADR-057).
//!
//! The internet-facing intake and the uptime checks run in this process,
//! as the `senvakara-hub` user, in the sandbox of `senvakara-hub.service`;
//! the collector (logs, the Docker gate, the metrics store and its secret
//! hash) is another process and another user. The hub reads only its own
//! file (`/etc/senvakara/hub.json`, [`super::HubFile`]) and keeps its data
//! in `/var/lib/senvakara-hub`.
//!
//! It answers the protocol of `docs/API.md` §12, `hub.*` methods only, on
//! the listening socket systemd hands it on stdin (`senvakara-hub.socket`,
//! `StandardInput=socket`): systemd creates that socket owned by the
//! agent's user, mode 0600, so the kernel lets only the agent and root
//! connect. The agent forwards the desktop's hub requests there and
//! collects the notices (`link.rs`).

use std::io::{self, Write};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use senvakara_monitor_core::protocol::{ErrorCode, ErrorReply, Frame, Request};

use super::{answer, Hub, HubFile};
use crate::server::{Out, Responder};

/// Where `senvakara-hub.socket` listens; the agent connects here.
pub const HUB_SOCKET: &str = "/run/senvakara-hub/hub.sock";

/// Connections served at once. The agent opens one per forwarded request:
/// its 8 desktop connections with 32 requests each could ask for more, and
/// those beyond are answered busy.
#[cfg(unix)]
const MAX_CONNECTIONS: usize = 64;

/// The hub as the answering side of a connection.
pub struct HubService {
    hub: Arc<Hub>,
    name: String,
}

impl HubService {
    pub fn new(hub: Arc<Hub>) -> Self {
        Self {
            hub,
            name: crate::agent_name(),
        }
    }
}

impl Responder for HubService {
    fn name(&self) -> &str {
        &self.name
    }

    /// Answers `hub.*` methods; anything else, the collector's methods
    /// included, is refused with code 4.
    fn respond<W: Write>(
        &self,
        id: u32,
        request: Request,
        cancel: &AtomicBool,
        out: &Out<W>,
    ) -> io::Result<Frame> {
        match request {
            Request::Hub(request) => {
                let mut send = |frame: &Frame| out.send(frame);
                answer(Some(&self.hub), id, request, cancel, &mut send)
            }
            other => {
                let reply = ErrorReply::new(
                    ErrorCode::UnknownMethod,
                    format!("the hub answers hub methods only, not {}", other.method()),
                );
                Ok(reply.to_frame(id))
            }
        }
    }
}

/// Runs the hub: opens `hub.db`, starts the checks and the intake, and
/// serves the socket on stdin until the process is stopped. Returns only
/// when it cannot start or the listener fails; the message says what to
/// fix.
#[cfg(unix)]
pub fn run_service(file: &HubFile) -> Result<(), String> {
    let listener = inherited_listener()?;
    std::fs::create_dir_all(&file.data_dir)
        .map_err(|error| format!("cannot create {}: {error}", file.data_dir.display()))?;
    let hub = Hub::open(
        &file.data_dir,
        file.config.clone(),
        file.roles.clone(),
        file.secret.clone(),
    )?;
    hub.start()?;
    let roles: Vec<&str> = file.roles.iter().map(|role| role.name()).collect();
    crate::log(format_args!(
        "{} serving the hub roles {} on its socket",
        crate::agent_name(),
        roles.join(", ")
    ));
    crate::server::serve(listener, Arc::new(HubService::new(hub)), MAX_CONNECTIONS)
        .map_err(|error| format!("the hub's listener failed: {error}"))
}

#[cfg(not(unix))]
pub fn run_service(_file: &HubFile) -> Result<(), String> {
    Err(crate::UNIX_ONLY.to_string())
}

/// The listening socket systemd passed as stdin. A copy of the descriptor
/// is taken, so no unsafe code is needed; a terminal or a pipe on stdin is
/// refused because it has no socket address.
#[cfg(unix)]
fn inherited_listener() -> Result<std::os::unix::net::UnixListener, String> {
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixListener;

    let refused = |detail: String| {
        format!(
            "the hub runs from its socket unit (senvakara-hub.socket), which hands it the \
             listening socket on stdin; {detail}"
        )
    };
    let fd = io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(|error| refused(format!("stdin cannot be copied ({error})")))?;
    let listener = UnixListener::from(fd);
    listener
        .local_addr()
        .map_err(|error| refused(format!("stdin is not a Unix socket ({error})")))?;
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use std::io::{pipe, Read};
    use std::thread;

    use senvakara_monitor_core::protocol::{
        Decoder, EventsSinceParams, Hello, HubRequest, Kind, VersionRange,
    };

    use super::*;
    use crate::hub::testing::hub;
    use crate::server::serve_connection;

    /// The frames the hub service sends for `requests`, after a handshake.
    fn frames_for(requests: &[Request]) -> Vec<Frame> {
        let service = Arc::new(HubService::new(hub().hub));
        let (hub_reads, mut to_hub) = pipe().unwrap();
        let (mut from_hub, hub_writes) = pipe().unwrap();
        let serving = thread::spawn(move || serve_connection(hub_reads, hub_writes, service));
        let hello = Hello {
            accepts: VersionRange::new(1, 1),
            client: "test".into(),
        };
        to_hub
            .write_all(&hello.to_frame().encode().unwrap())
            .unwrap();
        for (n, request) in requests.iter().enumerate() {
            let frame = request.to_frame(n as u32 + 1);
            to_hub.write_all(&frame.encode().unwrap()).unwrap();
        }
        let mut decoder = Decoder::new();
        let mut frames = Vec::new();
        let mut buf = [0u8; 4096];
        while frames.len() < requests.len() + 1 {
            let read = from_hub.read(&mut buf).unwrap();
            assert!(read > 0, "the hub closed early");
            decoder.push(&buf[..read]);
            while let Ok(Some(frame)) = decoder.next_frame() {
                frames.push(frame);
            }
        }
        drop(to_hub);
        serving.join().unwrap();
        frames
    }

    #[test]
    fn the_hub_service_answers_hub_methods_and_refuses_the_collectors() {
        let frames = frames_for(&[
            Request::Hub(HubRequest::Signals),
            Request::AgentInfo,
            Request::EventsSince(EventsSinceParams {
                cursor: 0,
                limit: 10,
            }),
            Request::SourcesGet,
        ]);
        assert_eq!(frames[0].kind, Kind::Welcome);
        let by_id = |id: u32| frames.iter().find(|frame| frame.id == id).unwrap();
        assert_eq!(by_id(1).kind, Kind::Response, "hub.signals is answered");
        for id in 2..=4 {
            let frame = by_id(id);
            assert_eq!(frame.kind, Kind::Error, "request {id}");
            let reply = ErrorReply::decode(&frame.payload).unwrap();
            assert_eq!(reply.code, ErrorCode::UnknownMethod, "request {id}");
        }
    }

    #[test]
    fn the_hub_units_of_monitoring_hub_use_this_socket_and_hub_file() {
        let units = "../../crates/workflow/modules/monitoring/hub";
        let socket = include_str!("../../../../crates/workflow/modules/monitoring/hub/hub.socket");
        let service =
            include_str!("../../../../crates/workflow/modules/monitoring/hub/hub.service");
        let listen = format!("ListenStream={HUB_SOCKET}");
        assert!(socket.lines().any(|l| l.trim_end() == listen), "{units}");
        let exec = format!(
            "ExecStart=/usr/local/bin/senvakara-agent hub --config {}",
            crate::hub::DEFAULT_HUB_FILE
        );
        assert!(service.lines().any(|l| l.trim_end() == exec), "{units}");
        let state = format!(
            "StateDirectory={}",
            crate::hub::HUB_DATA_DIR.trim_start_matches("/var/lib/")
        );
        assert!(service.lines().any(|l| l.trim_end() == state), "{units}");
    }
}
