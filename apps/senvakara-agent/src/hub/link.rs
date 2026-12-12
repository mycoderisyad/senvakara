//! The agent's way to the hub service (ADR-057).
//!
//! The hub roles run in their own unit, as their own user, and answer the
//! protocol on `/run/senvakara-hub/hub.sock`. systemd creates that socket
//! owned by the agent's user with mode 0600 (`senvakara-hub.socket`), so
//! only the agent (and root) may open it; the desktop never reaches it
//! directly and keeps its one SSH channel to the agent.
//!
//! [`forward`] carries one desktop request: it refuses the internal
//! `hub.notices.since` and any write without the per-host secret before a
//! byte goes to the hub, opens one connection per request, does the
//! handshake, and relays the hub's CHUNKs and last frame under the
//! desktop's request id. A CANCEL from the desktop, or the desktop going
//! away, becomes a CANCEL to the hub. [`HubLink::pull`] collects the hub's
//! notices into the agent's event log and learns the hub's roles for
//! `agent.info`.
//!
//! Bounded like the desktop's own client: the handshake within 10 s, no
//! more than 45 s without a frame, a PING every 15 s so the hub does not
//! drop a long stream, and 5 s for the END after a CANCEL.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use senvakara_monitor_core::protocol::{
    cancel_frame, from_payload, ping_frame, Decoder, End, EndStatus, ErrorCode, ErrorReply, Event,
    Frame, Hello, HubRequest, Kind, NoticesPage, NoticesQuery, Request, Role, SecretHash, Welcome,
    CONNECTION_ID, SUPPORTED,
};

use crate::store::Store;

/// The id of the one request on a connection to the hub.
const HUB_ID: u32 = 1;
/// How long the hub may take to answer HELLO.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// The longest wait for any frame of the hub.
const SILENCE: Duration = Duration::from_secs(45);
/// The hub drops a connection that sent nothing for 60 s.
const PING_EVERY: Duration = Duration::from_secs(15);
/// How long the hub may take to end a cancelled request.
const CANCEL_WAIT: Duration = Duration::from_secs(5);
/// How often the relay looks at the cancel flag and the clocks.
const TICK: Duration = Duration::from_millis(200);
/// Notices asked for at once: a page of them stays well inside one frame.
const PULL_LIMIT: u32 = 100;
/// Pages read by one pull; the rest waits for the next one.
const PULL_PAGES: usize = 20;
/// The longest notice kind and body the agent stores.
const MAX_NOTICE_KIND: usize = 64;
const MAX_NOTICE_BYTES: usize = 16 * 1024;

/// One open connection to the hub, in halves.
pub struct HubConn {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    /// Ends the connection both ways, so the reading thread returns.
    pub closer: Box<dyn FnMut() + Send>,
}

/// Opens connections to the hub; faked in tests.
pub trait HubConnect: Send + Sync {
    fn connect(&self) -> io::Result<HubConn>;
}

/// The hub's Unix socket.
#[cfg(unix)]
#[derive(Debug, Clone)]
pub struct UnixHub {
    path: std::path::PathBuf,
}

#[cfg(unix)]
impl UnixHub {
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

#[cfg(unix)]
impl HubConnect for UnixHub {
    fn connect(&self) -> io::Result<HubConn> {
        let stream = std::os::unix::net::UnixStream::connect(&self.path)?;
        stream.set_write_timeout(Some(HANDSHAKE))?;
        let reader = stream.try_clone()?;
        let closing = stream.try_clone()?;
        Ok(HubConn {
            reader: Box::new(reader),
            writer: Box::new(stream),
            closer: Box::new(move || {
                let _ = closing.shutdown(std::net::Shutdown::Both);
            }),
        })
    }
}

/// The agent's side of the hub service: how to reach it, and the roles it
/// last said it runs.
pub struct HubLink {
    connect: Box<dyn HubConnect>,
    roles: Mutex<Vec<Role>>,
}

impl HubLink {
    pub fn new(connect: Box<dyn HubConnect>) -> Self {
        Self {
            connect,
            roles: Mutex::new(Vec::new()),
        }
    }

    /// The hub's roles as of the last pull; none when no hub answered.
    pub fn roles(&self) -> Vec<Role> {
        self.roles.lock().unwrap().clone()
    }

    /// Moves the hub's new notices into the agent's event log and returns
    /// how many it stored. No hub on this host is not a failure: it
    /// forgets the roles and stores nothing.
    ///
    /// Blocking: one local connection per page. Fails with a sentence when
    /// the hub cannot be asked or the store cannot be written.
    pub fn pull(&self, store: &Mutex<Store>) -> Result<usize, String> {
        let mut stored = 0;
        for _ in 0..PULL_PAGES {
            let cursor = store
                .lock()
                .unwrap()
                .hub_cursor()
                .map_err(|error| format!("cannot read the hub cursor: {error}"))?;
            let conn = match self.connect.connect() {
                Ok(conn) => conn,
                Err(error) if absent(&error) => {
                    self.roles.lock().unwrap().clear();
                    return Ok(stored);
                }
                Err(error) => return Err(unreached(&error).message),
            };
            let query = HubRequest::NoticesSince(NoticesQuery {
                cursor,
                limit: PULL_LIMIT,
            });
            let never = AtomicBool::new(false);
            let frame = exchange(conn, HUB_ID, &query, &never, &mut |_| Ok(()))
                .map_err(|error| format!("the hub connection failed: {error}"))?;
            if frame.kind != Kind::Response {
                let said = ErrorReply::decode(&frame.payload)
                    .map(|reply| reply.message)
                    .unwrap_or_else(|_| format!("{:?}", frame.kind));
                return Err(format!("the hub refused to hand over its notices: {said}"));
            }
            let page: NoticesPage = from_payload(&frame.payload)
                .map_err(|error| format!("the hub's notices did not parse: {error}"))?;
            *self.roles.lock().unwrap() = page.roles.clone();
            let full = page.notices.len() >= PULL_LIMIT as usize;
            let kept: Vec<Event> = page.notices.into_iter().filter(acceptable).collect();
            store
                .lock()
                .unwrap()
                .import_hub_notices(&kept, page.next_cursor)
                .map_err(|error| format!("cannot store the hub's notices: {error}"))?;
            stored += kept.len();
            if !full {
                break;
            }
        }
        Ok(stored)
    }
}

/// Carries one desktop request to the hub and its answer back under `id`.
/// CHUNKs go through `send`; the last frame is returned for the caller to
/// send.
///
/// Refused here, before the hub is asked: an internal method (code 4), a
/// write without the per-host secret (code 7), and every hub method when
/// this host has no hub (code 4, as an agent without hub roles answered).
///
/// Fails only when `send` fails, that is when the desktop is gone.
pub fn forward(
    link: Option<&HubLink>,
    secret: Option<&SecretHash>,
    id: u32,
    request: HubRequest,
    cancel: &AtomicBool,
    send: &mut dyn FnMut(&Frame) -> io::Result<()>,
) -> io::Result<Frame> {
    if request.is_internal() {
        let reply = ErrorReply::new(
            ErrorCode::UnknownMethod,
            format!("{} is not a method the desktop may call", request.method()),
        );
        return Ok(reply.to_frame(id));
    }
    if let Some(auth) = request.auth() {
        if !secret.is_some_and(|hash| hash.matches(&auth.secret)) {
            let reply = ErrorReply::new(
                ErrorCode::Unauthorized,
                "a write request needs the per-host secret",
            );
            return Ok(reply.to_frame(id));
        }
    }
    let Some(link) = link else {
        return Ok(no_hub().to_frame(id));
    };
    match link.connect.connect() {
        Ok(conn) => exchange(conn, id, &request, cancel, send),
        Err(error) => Ok(unreached(&error).to_frame(id)),
    }
}

fn no_hub() -> ErrorReply {
    ErrorReply::new(ErrorCode::UnknownMethod, "no hub runs on this host")
}

/// No socket, or nothing behind it: the hub is not installed.
fn absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

fn unreached(error: &io::Error) -> ErrorReply {
    if absent(error) {
        return no_hub();
    }
    let message = match error.kind() {
        io::ErrorKind::PermissionDenied => "the agent may not open the hub's socket".to_string(),
        _ => format!("the hub cannot be reached: {error}"),
    };
    ErrorReply::new(ErrorCode::Internal, message)
}

/// Only the hub's own kinds, of a sane size, reach the agent's event log:
/// a hub must not speak for the collector's rules (`alert.*`).
fn acceptable(notice: &Event) -> bool {
    let fits = notice.body.to_string().len() <= MAX_NOTICE_BYTES;
    let kind = &notice.kind;
    let named = kind.len() <= MAX_NOTICE_KIND
        && kind.starts_with("hub.")
        && kind
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_');
    if !(fits && named) {
        super::log(format_args!(
            "a hub notice was dropped: kind or size not accepted"
        ));
    }
    fits && named
}

/// One request on its own connection; the reader runs on a thread of its
/// own so the relay can watch the cancel flag and the clocks.
fn exchange(
    conn: HubConn,
    id: u32,
    request: &HubRequest,
    cancel: &AtomicBool,
    send: &mut dyn FnMut(&Frame) -> io::Result<()>,
) -> io::Result<Frame> {
    let HubConn {
        reader,
        mut writer,
        mut closer,
    } = conn;
    let (sender, frames) = mpsc::sync_channel(16);
    let reading = thread::Builder::new()
        .name("hub-link".into())
        .spawn(move || read_frames(reader, &sender));
    if reading.is_err() {
        closer();
        let reply = ErrorReply::new(ErrorCode::Busy, "the agent cannot start another thread");
        return Ok(reply.to_frame(id));
    }
    let last = converse(writer.as_mut(), &frames, id, request, cancel, send);
    // Dropping the receiver and the writer, then shutting the socket,
    // ends the reading thread on both a socket and a pipe.
    drop(frames);
    drop(writer);
    closer();
    last
}

fn read_frames(mut reader: Box<dyn Read + Send>, sender: &SyncSender<Result<Frame, String>>) {
    let mut decoder = Decoder::new();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let read = match reader.read(&mut buf) {
            Ok(0) => return,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        decoder.push(&buf[..read]);
        loop {
            match decoder.next_frame() {
                Ok(Some(frame)) => {
                    if sender.send(Ok(frame)).is_err() {
                        return;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = sender.send(Err(error.to_string()));
                    return;
                }
            }
        }
    }
}

fn write_frame(writer: &mut dyn Write, frame: &Frame) -> io::Result<()> {
    let bytes = frame
        .encode()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    writer.write_all(&bytes)?;
    writer.flush()
}

/// The handshake, the request and the relay of its answer.
fn converse(
    writer: &mut dyn Write,
    frames: &Receiver<Result<Frame, String>>,
    id: u32,
    request: &HubRequest,
    cancel: &AtomicBool,
    send: &mut dyn FnMut(&Frame) -> io::Result<()>,
) -> io::Result<Frame> {
    let mut relay = Relay {
        id,
        streamed: false,
    };
    let hello = Hello {
        accepts: SUPPORTED,
        client: crate::agent_name(),
    };
    if write_frame(writer, &hello.to_frame()).is_err() {
        return Ok(relay.failed("the hub closed the connection"));
    }
    match frames.recv_timeout(HANDSHAKE) {
        Ok(Ok(frame)) if frame.kind == Kind::Welcome && Welcome::decode(&frame.payload).is_ok() => {
        }
        // The hub turned the connection away, for example when busy.
        Ok(Ok(frame)) if frame.kind == Kind::Error => {
            return Ok(Frame::new(Kind::Error, id, frame.payload));
        }
        _ => return Ok(relay.failed("the hub did not answer the handshake")),
    }
    let asked = Request::Hub(request.clone()).to_frame(HUB_ID);
    if write_frame(writer, &asked).is_err() {
        return Ok(relay.failed("the hub closed the connection"));
    }
    let mut heard = Instant::now();
    let mut pinged = Instant::now();
    let mut cancelled: Option<Instant> = None;
    loop {
        match frames.recv_timeout(TICK) {
            Ok(Ok(frame)) => {
                heard = Instant::now();
                if let Some(last) = relay.pass(frame, send)? {
                    return Ok(last);
                }
            }
            Ok(Err(reason)) => {
                return Ok(relay.failed(&format!("the hub broke the protocol: {reason}")));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Ok(relay.failed("the hub closed the connection"));
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if cancel.load(Ordering::SeqCst) && cancelled.is_none() {
            cancelled = Some(Instant::now());
            let _ = write_frame(writer, &cancel_frame(HUB_ID));
        }
        if cancelled.is_some_and(|at| at.elapsed() >= CANCEL_WAIT) {
            return Ok(End::new(EndStatus::Cancelled, "cancelled").to_frame(id));
        }
        if heard.elapsed() >= SILENCE {
            return Ok(relay.failed("the hub stopped answering"));
        }
        if pinged.elapsed() >= PING_EVERY {
            pinged = Instant::now();
            if write_frame(writer, &ping_frame(0)).is_err() {
                return Ok(relay.failed("the hub closed the connection"));
            }
        }
    }
}

/// The answer as the desktop sees it.
struct Relay {
    id: u32,
    /// A CHUNK went to the desktop, so a failure must be an END.
    streamed: bool,
}

impl Relay {
    /// Passes one frame of the hub on; `Some` with the last frame.
    fn pass(
        &mut self,
        frame: Frame,
        send: &mut dyn FnMut(&Frame) -> io::Result<()>,
    ) -> io::Result<Option<Frame>> {
        match (frame.kind, frame.id) {
            (Kind::Chunk, HUB_ID) => {
                send(&Frame::new(Kind::Chunk, self.id, frame.payload))?;
                self.streamed = true;
                Ok(None)
            }
            (Kind::Response | Kind::Error | Kind::End, HUB_ID) => {
                Ok(Some(Frame::new(frame.kind, self.id, frame.payload)))
            }
            (Kind::Error, CONNECTION_ID) if !self.streamed => {
                Ok(Some(Frame::new(Kind::Error, self.id, frame.payload)))
            }
            (Kind::Pong, CONNECTION_ID) => Ok(None),
            _ => Ok(Some(self.failed("the hub sent a frame out of turn"))),
        }
    }

    fn failed(&self, message: &str) -> Frame {
        if self.streamed {
            End::new(EndStatus::Failed, message).to_frame(self.id)
        } else {
            ErrorReply::new(ErrorCode::Internal, message).to_frame(self.id)
        }
    }
}

#[cfg(test)]
mod tests;
