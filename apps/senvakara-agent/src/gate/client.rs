//! The agent's side of the read-only Docker gate (ADR-044, MON-IMPL-47):
//! container list, logs and events, asked of the gate's socket
//! (`docker_gate_socket`, by default [`super::SOCKET_PATH`]) as one `GET`
//! per connection, always within the gate's allow-list ([`super::decide`]),
//! which the tests check every request against.
//!
//! Every read is bounded: the head at [`http::MAX_HEAD`] bytes and
//! [`HEAD_DEADLINE`], a one-shot body by the caller's cap, a log frame at
//! [`demux::MAX_FRAME`]. A stream (logs with `follow`, events) has no read
//! deadline; its reader ends it with the closer, which shuts the socket so
//! a read blocked in another thread returns.

mod demux;
mod http;

use std::io::{self, BufReader, Cursor, Read, Write};
use std::time::Duration;

use senvakara_monitor_core::logline::Timestamp;

use self::demux::{Demux, MULTIPLEXED};
use self::http::{parse_head, read_capped, Body, MAX_HEAD};
use super::head::head_end;

/// How long the gate and Docker may take to send the head of an answer.
pub const HEAD_DEADLINE: Duration = Duration::from_secs(10);

/// Bytes of an error answer's body kept for its message.
const ERROR_BODY: usize = 4096;

/// Longest error message kept, in characters.
const MAX_MESSAGE_CHARS: usize = 300;

/// A connection to the gate.
pub trait GateStream: Read + Write + Send {
    /// Sets how long one read may wait; `None` waits for ever.
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;

    /// Something that ends the connection both ways, so a read blocked in
    /// another thread returns.
    fn closer(&self) -> io::Result<Box<dyn FnMut() + Send>>;
}

/// Opens connections to the gate; faked in tests.
pub trait GateConnect: Send + Sync {
    fn connect(&self) -> io::Result<Box<dyn GateStream>>;
}

/// The gate's Unix socket.
#[cfg(unix)]
#[derive(Debug, Clone)]
pub struct UnixGate {
    path: std::path::PathBuf,
}

#[cfg(unix)]
impl UnixGate {
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

#[cfg(unix)]
impl GateStream for std::os::unix::net::UnixStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        std::os::unix::net::UnixStream::set_read_timeout(self, timeout)
    }

    fn closer(&self) -> io::Result<Box<dyn FnMut() + Send>> {
        let clone = self.try_clone()?;
        Ok(Box::new(move || {
            let _ = clone.shutdown(std::net::Shutdown::Both);
        }))
    }
}

#[cfg(unix)]
impl GateConnect for UnixGate {
    fn connect(&self) -> io::Result<Box<dyn GateStream>> {
        let stream = std::os::unix::net::UnixStream::connect(&self.path)?;
        stream.set_write_timeout(Some(HEAD_DEADLINE))?;
        Ok(Box::new(stream))
    }
}

/// Why a gate request gave no answer to use.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GateError {
    /// No socket: the gate is not installed, or Docker is not there.
    #[error("the Docker gate is not installed")]
    Absent,
    /// The agent's user may not connect to the socket.
    #[error("the agent may not use the Docker gate socket ({0})")]
    Denied(String),
    /// The gate refused the request (403): not on its allow-list.
    #[error("the Docker gate refused the request: {0}")]
    Refused(String),
    /// Docker has no such container (404).
    #[error("Docker has no such container: {0}")]
    NoSuchContainer(String),
    /// Docker or the gate answered with another error status.
    #[error("Docker answered {status}: {message}")]
    Status { status: u16, message: String },
    /// The connection failed or the answer broke the protocol.
    #[error("the Docker gate failed: {0}")]
    Io(String),
}

impl GateError {
    fn from_connect(error: &io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => Self::Absent,
            io::ErrorKind::PermissionDenied => Self::Denied(error.to_string()),
            _ => Self::Io(error.to_string()),
        }
    }
}

fn io_error(error: io::Error) -> GateError {
    GateError::Io(error.to_string())
}

/// A body still to be read from the gate.
pub type GateBody = Box<dyn Read + Send>;

/// A 200 answer whose body is still to be read.
pub struct Answer {
    pub content_type: String,
    pub body: GateBody,
    /// Ends the connection; see [`GateStream::closer`].
    pub closer: Box<dyn FnMut() + Send>,
}

impl Answer {
    /// The body as log text: Docker's frame headers taken out.
    pub fn into_log_text(self) -> (GateBody, Box<dyn FnMut() + Send>) {
        let multiplexed = self
            .content_type
            .to_ascii_lowercase()
            .starts_with(MULTIPLEXED);
        let body: GateBody = Box::new(Demux::new(self.body, multiplexed));
        (body, self.closer)
    }
}

/// Sends `GET target` to the gate and reads the head of the answer within
/// [`HEAD_DEADLINE`]; one read of the body then waits at most `body_wait`
/// (`None`: until the closer ends it).
///
/// Fails with [`GateError`] when the gate is not there, refuses, or Docker
/// answers anything but 200; the message of an error answer is kept.
pub fn get(
    gate: &dyn GateConnect,
    target: &str,
    body_wait: Option<Duration>,
) -> Result<Answer, GateError> {
    let mut stream = gate
        .connect()
        .map_err(|error| GateError::from_connect(&error))?;
    stream
        .set_read_timeout(Some(HEAD_DEADLINE))
        .map_err(io_error)?;
    let request =
        format!("GET {target} HTTP/1.1\r\nHost: docker-gate\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).map_err(io_error)?;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let end = loop {
        let end = head_end(&buf);
        if end.unwrap_or(buf.len()) > MAX_HEAD {
            return Err(GateError::Io("the answer's head is too long".into()));
        }
        if let Some(end) = end {
            break end;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err(GateError::Io("the gate closed before answering".into())),
            Ok(read) => buf.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(io_error(error)),
        }
    };
    let head = parse_head(&buf[..end]).map_err(io_error)?;
    let framing = head.framing().map_err(io_error)?;
    let closer = stream.closer().map_err(io_error)?;
    let wait = if head.status == 200 {
        body_wait
    } else {
        Some(HEAD_DEADLINE)
    };
    stream.set_read_timeout(wait).map_err(io_error)?;
    let rest = Cursor::new(buf[end..].to_vec());
    let mut body = Body::new(BufReader::new(rest.chain(stream)), framing);
    if head.status != 200 {
        let text = read_capped(&mut (&mut body).take(ERROR_BODY as u64), ERROR_BODY)
            .ok()
            .flatten()
            .unwrap_or_default();
        let message = error_message(&text);
        return Err(match head.status {
            403 => GateError::Refused(message),
            404 => GateError::NoSuchContainer(message),
            status => GateError::Status { status, message },
        });
    }
    let content_type = head.header("content-type").unwrap_or_default().to_string();
    Ok(Answer {
        content_type,
        body: Box::new(body),
        closer,
    })
}

/// Docker's `{"message": "..."}`, or the gate's plain text, as one short
/// line of plain text.
fn error_message(body: &[u8]) -> String {
    let text = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value.get("message")?.as_str().map(str::to_string))
        .unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_MESSAGE_CHARS)
        .collect();
    let line = line.trim();
    if line.is_empty() {
        "no reason given".to_string()
    } else {
        line.to_string()
    }
}

/// Reads a whole one-shot body of at most `cap` bytes.
///
/// Fails when the body is longer or the connection breaks.
pub fn read_body(answer: Answer, cap: usize) -> Result<Vec<u8>, GateError> {
    let Answer {
        mut body,
        mut closer,
        ..
    } = answer;
    let read = read_capped(&mut body, cap);
    closer();
    read.map_err(io_error)?
        .ok_or_else(|| GateError::Io(format!("the answer is larger than {cap} bytes")))
}

/// Unix seconds with nanoseconds, as the gate accepts for `since` and
/// `until`: `1765440000.250000000`. A time before 1970 is sent as 0.
pub fn unix_time(at: Timestamp) -> String {
    let nanos = at.unix_nanos().max(0);
    format!(
        "{}.{:09}",
        nanos.div_euclid(1_000_000_000),
        nanos.rem_euclid(1_000_000_000)
    )
}

/// The logs of container `name` with timestamps: from `since` on (all of
/// its log when `None` and not following, only new lines when following),
/// up to `until`, and with `follow` kept open for new lines.
pub fn logs_target(
    name: &str,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
    follow: bool,
) -> String {
    let mut target = format!("/containers/{name}/logs?stdout=1&stderr=1&timestamps=1");
    if follow {
        target.push_str("&follow=1");
    }
    match since {
        Some(since) => target.push_str(&format!("&since={}", unix_time(since))),
        None if follow => target.push_str("&tail=0"),
        None => {}
    }
    if let Some(until) = until {
        target.push_str(&format!("&until={}", unix_time(until)));
    }
    target
}

/// Every container, running or not.
pub const LIST_TARGET: &str = "/containers/json?all=1";

/// The container events the agent follows, from `since` on (Unix
/// seconds with nanoseconds) or from now.
pub fn events_target(since: Option<Timestamp>) -> String {
    let filters = serde_json::json!({
        "type": ["container"],
        "event": super::EVENTS,
    });
    let mut target = format!("/events?filters={}", encode(&filters.to_string()));
    if let Some(since) = since {
        target.push_str(&format!("&since={}", unix_time(since)));
    }
    target
}

/// Percent-encodes all but the unreserved characters (RFC 3986).
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 3);
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests;
