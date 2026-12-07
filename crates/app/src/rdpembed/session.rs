//! One embedded Remote Desktop session in its own helper process.
//!
//! [`connect`] refuses to start without a pinned certificate, then writes
//! Connect (with the pin) and Password in one go and hands back an
//! [`RdpSession`] at once; `Connected`, the frames and `Ended` reach the
//! caller's [`Sink`] from a reader thread. Input is queued from any thread
//! without blocking and written by a writer thread. Dropping the handle
//! closes the session: Close is sent, stdin is closed, and the helper is
//! killed if it has not exited after a short grace.

use super::helper::{self, locate_helper, Stopper};
use super::ipc::{self, ConnectRequest, HelperMessage, Input};
use super::password;
use super::trust::{endpoint, helper_address, refused};
use super::{RdpEnd, RdpEvent};
use crate::logging;
use crate::sink::Sink;
use crate::state::AppState;
use senvakara_core::ErrorCode;
use senvakara_storage::{RdpEndpoint, RdpSecurity};
use std::fmt;
use std::io::{BufReader, Read, Write};
use std::process::ChildStdout;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;
use zeroize::Zeroizing;

/// How long a session may take to reach `Connected`. The helper's own
/// limits add up to 50 s (TCP 10, negotiation and TLS 10, the rest 30).
const CONNECT_LIMIT: Duration = Duration::from_secs(70);
/// How long a closed session may take to shut down gracefully (the helper
/// allows the server 2 s) before the helper is killed.
const CLOSE_GRACE: Duration = Duration::from_secs(3);
/// How long a helper that ended its session may take to exit.
const EXIT_WAIT: Duration = Duration::from_secs(1);

/// What the UI asks for to open a session.
pub struct RdpConnect {
    pub host_id: String,
    /// The password typed for this connection; `None` (or empty) uses the
    /// saved one.
    pub password: Option<Zeroizing<String>>,
    /// The desktop size to ask for, 1..=8192 a side, 16,777,216 pixels at
    /// most. The server may choose another; frames carry the real size.
    pub width: u16,
    pub height: u16,
}

// Hand-written so the password can never reach a log or a test failure.
impl fmt::Debug for RdpConnect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RdpConnect")
            .field("host_id", &self.host_id)
            .field("password", &self.password.as_ref().map(|_| "[secret]"))
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

enum Op {
    Input(Input),
    /// The handle was dropped: send Close and close stdin.
    Close,
    /// The reader saw the end: close stdin.
    Ended,
}

/// A running session. Every method only queues and returns at once, so the
/// UI thread may call them; input sent before `Connected` is dropped by the
/// helper. Dropping the handle closes the session.
pub struct RdpSession {
    ops: Sender<Op>,
    stop: Stopper,
}

impl fmt::Debug for RdpSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RdpSession")
    }
}

impl RdpSession {
    fn send(&self, input: Input) {
        // The session may have ended already; then there is nobody to tell.
        let _ = self.ops.send(Op::Input(input));
    }

    /// An X11 keysym went down or up.
    pub fn key(&self, keysym: u32, down: bool) {
        self.send(Input::Key { keysym, down });
    }

    /// The pointer in desktop pixels with the buttons held: 1 left,
    /// 2 middle, 4 right, 8 wheel up, 16 wheel down (send a wheel bit set,
    /// then cleared, for one notch).
    pub fn pointer(&self, x: u16, y: u16, mask: u8) {
        self.send(Input::Pointer { x, y, mask });
    }

    /// Let go of every key and button held on the host.
    pub fn release_all(&self) {
        self.send(Input::ReleaseAll);
    }

    pub fn ctrl_alt_del(&self) {
        self.send(Input::CtrlAltDel);
    }

    /// Frames are sent only while visible (the default).
    pub fn set_visible(&self, visible: bool) {
        self.send(Input::Visible(visible));
    }

    /// Close the session; the same as dropping the handle.
    pub fn close(self) {}
}

impl Drop for RdpSession {
    fn drop(&mut self) {
        let _ = self.ops.send(Op::Close);
        self.stop.stop(CLOSE_GRACE);
    }
}

/// What a session needs from the host's settings.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    host: String,
    port: u16,
    user: String,
    domain: Option<String>,
    pin: String,
    expect_nla: bool,
    password_ref: Option<String>,
}

/// The session plan, refused when no certificate is pinned: the caller
/// must probe and get the user's acceptance first.
fn plan(rdp: &RdpEndpoint) -> Result<Plan, RdpEnd> {
    let (Some(pin), Some(security)) = (&rdp.cert_fingerprint, rdp.cert_security) else {
        return Err(RdpEnd::NotTrusted);
    };
    let name = rdp.username.trim();
    if name.is_empty() {
        return Err(refused(
            ErrorCode::InvalidInput,
            "add the user name to the host before connecting",
        ));
    }
    // `DOMAIN\user` names a domain; `user@domain` goes as it is.
    let (domain, user) = match name.split_once('\\') {
        Some((domain, user)) => (Some(domain.to_string()), user.to_string()),
        None => (None, name.to_string()),
    };
    Ok(Plan {
        host: helper_address(&rdp.address).to_string(),
        port: rdp.port,
        user,
        domain: domain.filter(|domain| !domain.is_empty()),
        pin: pin.clone(),
        expect_nla: security == RdpSecurity::Nla,
        password_ref: rdp.password_ref.clone(),
    })
}

/// Open a session on `request.host_id`. Refused with
/// [`RdpEnd::NotTrusted`] before anything starts when no certificate is
/// pinned. Blocking (database, credential store, process start): run it off
/// the UI thread. Returns once the helper has the request; the outcome
/// arrives at `sink`.
pub(crate) fn connect(
    state: &AppState,
    request: RdpConnect,
    sink: Sink<RdpEvent>,
) -> Result<RdpSession, RdpEnd> {
    let RdpConnect {
        host_id,
        password,
        width,
        height,
    } = request;
    let plan = plan(&endpoint(&state.db.lock().unwrap(), &host_id)?)?;
    let password = match password.filter(|p| !p.is_empty()) {
        Some(password) => password,
        None => password::saved(state, plan.password_ref.as_deref())?,
    };
    let request = ConnectRequest {
        host: &plan.host,
        port: plan.port,
        user: &plan.user,
        domain: plan.domain.as_deref(),
        pin: &plan.pin,
        expect_nla: plan.expect_nla,
        width,
        height,
    };
    let frames = ipc::connect_frames(&request, &password)
        .map_err(|reason| refused(ErrorCode::InvalidInput, reason))?;
    drop(password);
    let path = locate_helper()?;
    let session = start(helper::spawn(&path, CONNECT_LIMIT)?, frames, sink, &host_id)?;
    logging::info(&format!(
        "embedded remote desktop session started for host {host_id}"
    ));
    Ok(session)
}

/// Hand the request to a started helper and start the reader and writer.
fn start(
    helper: helper::Helper,
    frames: Zeroizing<Vec<u8>>,
    sink: Sink<RdpEvent>,
    host_id: &str,
) -> Result<RdpSession, RdpEnd> {
    let helper::Helper {
        mut stdin,
        stdout,
        stop,
        watch,
    } = helper;
    // Written straight from the wiped buffer: the standard library's pipe
    // writes make no copy of their own.
    let written = stdin.write_all(&frames).and_then(|()| stdin.flush());
    drop(frames);
    if written.is_err() {
        stop.stop(Duration::ZERO);
        return Err(RdpEnd::HelperFailed);
    }
    let (ops, queue) = mpsc::channel();
    let writer_stop = stop.clone();
    let writer = thread::Builder::new()
        .name("rdp-session-write".into())
        .spawn(move || {
            if write_session(stdin, queue) {
                // The helper stopped reading: the session cannot go on.
                writer_stop.stop(Duration::ZERO);
            }
        });
    if writer.is_err() {
        stop.stop(Duration::ZERO);
        return Err(RdpEnd::HelperFailed);
    }
    let reader_ops = ops.clone();
    let reader_stop = stop.clone();
    let label = host_id.to_string();
    let reader = thread::Builder::new()
        .name("rdp-session-read".into())
        .spawn(move || read_session(stdout, sink, reader_ops, reader_stop, watch, &label));
    if reader.is_err() {
        let _ = ops.send(Op::Ended);
        stop.stop(Duration::ZERO);
        return Err(RdpEnd::HelperFailed);
    }
    Ok(RdpSession { ops, stop })
}

/// How the reader's loop ended.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// The helper said why, or failed.
    Ended(RdpEnd),
    /// The sink returned `false`: nobody watches any more.
    ViewerGone,
}

/// Hand the helper's messages to `sink` until the session ends. Only
/// `Connected` first, then frames, then `Ended` are accepted; anything else
/// is a helper failure.
fn pump(input: &mut impl Read, sink: &Sink<RdpEvent>, ready: &AtomicBool) -> Outcome {
    let mut connected = false;
    loop {
        let message = match ipc::read_message(input) {
            Ok(Some(message)) => message,
            Ok(None) => return Outcome::Ended(RdpEnd::HelperFailed),
            Err(error) => {
                logging::warn(&format!("remote desktop helper: {error}"));
                return Outcome::Ended(RdpEnd::HelperFailed);
            }
        };
        let event = match message {
            HelperMessage::Connected {
                width,
                height,
                security,
            } if !connected => {
                connected = true;
                ready.store(true, Ordering::Release);
                RdpEvent::Connected {
                    width,
                    height,
                    security,
                }
            }
            HelperMessage::Frame(frame) if connected => RdpEvent::Frame(frame),
            HelperMessage::Ended(end) => return Outcome::Ended(end),
            _ => return Outcome::Ended(RdpEnd::HelperFailed),
        };
        if !sink(event) {
            return Outcome::ViewerGone;
        }
    }
}

fn read_session(
    stdout: BufReader<ChildStdout>,
    sink: Sink<RdpEvent>,
    ops: Sender<Op>,
    stop: Stopper,
    watch: std::sync::Arc<helper::Watch>,
    host_id: &str,
) {
    let mut stdout = stdout;
    let end = match pump(&mut stdout, &sink, &watch.ready) {
        Outcome::ViewerGone => {
            let _ = ops.send(Op::Close);
            stop.stop(CLOSE_GRACE);
            RdpEnd::Closed
        }
        Outcome::Ended(end) => {
            let _ = ops.send(Op::Ended);
            let end = match end {
                RdpEnd::HelperFailed if watch.timed_out.load(Ordering::Acquire) => RdpEnd::Timeout,
                end => end,
            };
            // A helper that failed is not given time to do anything else.
            let grace = if end == RdpEnd::HelperFailed {
                Duration::ZERO
            } else {
                EXIT_WAIT
            };
            stop.stop(grace);
            end
        }
    };
    logging::info(&format!(
        "embedded remote desktop session for host {host_id} ended: {end:?}"
    ));
    sink(RdpEvent::Ended(end));
}

/// Write queued input until the session closes; `true` when a write failed.
/// Consecutive pointer moves with the same buttons are merged, so a slow
/// pipe gets the latest position instead of a backlog. Dropping `stdin` on
/// return closes it.
fn write_session(mut stdin: impl Write, queue: Receiver<Op>) -> bool {
    let mut pending = None;
    loop {
        let op = match pending.take() {
            Some(op) => op,
            None => queue.recv().unwrap_or(Op::Close),
        };
        let mut input = match op {
            Op::Input(input) => input,
            Op::Close => {
                let close = ipc::input_frame(Input::Close);
                return stdin
                    .write_all(&close)
                    .and_then(|()| stdin.flush())
                    .is_err();
            }
            Op::Ended => return false,
        };
        while let Input::Pointer { mask, .. } = input {
            match queue.try_recv() {
                Ok(Op::Input(next @ Input::Pointer { mask: same, .. })) if same == mask => {
                    input = next;
                }
                Ok(other) => {
                    pending = Some(other);
                    break;
                }
                Err(_) => break,
            }
        }
        let frame = ipc::input_frame(input);
        if stdin
            .write_all(&frame)
            .and_then(|()| stdin.flush())
            .is_err()
        {
            return true;
        }
    }
}

#[cfg(test)]
mod tests;
