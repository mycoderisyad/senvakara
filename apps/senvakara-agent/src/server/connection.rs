//! One connection: the handshake, then requests multiplexed by id.

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use senvakara_monitor_core::protocol::{
    answer_hello, decode_nonce, pong_frame, Decoder, ErrorCode, ErrorReply, Frame, Hello, Kind,
    Request, CONNECTION_ID, MAX_IN_FLIGHT, SUPPORTED,
};

use super::Responder;

/// How a connection ended, for the agent's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The peer closed the stream between frames.
    Closed,
    /// The peer's versions do not overlap the agent's; MISMATCH was sent.
    Mismatch,
    /// The peer broke the protocol; an ERROR with id 0 was sent if the
    /// stream still took it.
    Protocol(String),
    /// Nothing arrived within the read timeout.
    Idle,
    /// Reading or writing failed.
    Io(String),
}

/// The writing half, shared by the connection thread and the request
/// threads. Frames are written whole under the lock, so the answers of
/// several requests interleave only at frame boundaries.
pub struct Out<W> {
    inner: Arc<Mutex<W>>,
}

impl<W> Clone for Out<W> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<W: Write> Out<W> {
    /// Writes one whole frame.
    pub fn send(&self, frame: &Frame) -> io::Result<()> {
        let bytes = frame
            .encode()
            .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
        let mut writer = self.inner.lock().unwrap();
        writer.write_all(&bytes)?;
        writer.flush()
    }
}

/// Cancel flags of the requests still being answered, by id.
type InFlight = Arc<Mutex<HashMap<u32, Arc<AtomicBool>>>>;

/// Request threads only parse, read the store and encode; a small stack
/// keeps 32 of them cheap.
const REQUEST_STACK: usize = 256 * 1024;

/// Serves one connection until the peer closes it, breaks the protocol or
/// falls silent (when `reader` has a read timeout).
///
/// Blocking: run it on the connection's own thread.
pub fn serve_connection<R, W, A>(mut reader: R, writer: W, ctx: Arc<A>) -> Outcome
where
    R: Read,
    W: Write + Send + 'static,
    A: Responder,
{
    let out = Out {
        inner: Arc::new(Mutex::new(writer)),
    };
    let in_flight = InFlight::default();
    let outcome = read_frames(&mut reader, &out, &ctx, &in_flight);
    // Whatever ended the connection, stop the answers still streaming.
    for cancel in in_flight.lock().unwrap().values() {
        cancel.store(true, Ordering::SeqCst);
    }
    outcome
}

fn read_frames<R, W, A>(reader: &mut R, out: &Out<W>, ctx: &Arc<A>, in_flight: &InFlight) -> Outcome
where
    R: Read,
    W: Write + Send + 'static,
    A: Responder,
{
    let mut decoder = Decoder::new();
    let mut welcomed = false;
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let read = match reader.read(&mut buf) {
            Ok(0) => {
                return match decoder.finish() {
                    Ok(()) => Outcome::Closed,
                    Err(error) => Outcome::Protocol(error.to_string()),
                }
            }
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Outcome::Idle
            }
            Err(error) => return Outcome::Io(error.to_string()),
        };
        decoder.push(&buf[..read]);
        loop {
            let frame = match decoder.next_frame() {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(error) => return refuse(out, error.to_string()),
            };
            let step = if welcomed {
                handle(frame, out, ctx, in_flight)
            } else {
                let step = greet(&frame, out, ctx.as_ref());
                welcomed = step.is_none();
                step
            };
            if let Some(outcome) = step {
                return outcome;
            }
        }
    }
}

/// Sends an ERROR on the connection id and ends the connection.
fn refuse<W: Write>(out: &Out<W>, reason: String) -> Outcome {
    let _ =
        out.send(&ErrorReply::new(ErrorCode::Protocol, reason.as_str()).to_frame(CONNECTION_ID));
    Outcome::Protocol(reason)
}

fn send<W: Write>(out: &Out<W>, frame: &Frame) -> Option<Outcome> {
    out.send(frame)
        .err()
        .map(|error| Outcome::Io(error.to_string()))
}

/// Handles the first frame; `None` when the connection goes on.
fn greet<W: Write, A: Responder>(frame: &Frame, out: &Out<W>, ctx: &A) -> Option<Outcome> {
    if frame.kind != Kind::Hello || frame.id != CONNECTION_ID {
        return Some(refuse(
            out,
            "the first frame must be HELLO with id 0".into(),
        ));
    }
    let hello = match Hello::decode(&frame.payload) {
        Ok(hello) => hello,
        Err(error) => return Some(refuse(out, format!("bad HELLO: {error}"))),
    };
    let answer = answer_hello(SUPPORTED, ctx.name(), &hello);
    let mismatch = answer.kind == Kind::Mismatch;
    send(out, &answer).or(mismatch.then_some(Outcome::Mismatch))
}

/// Handles a frame after the handshake; `None` when the connection goes on.
fn handle<W, A>(frame: Frame, out: &Out<W>, ctx: &Arc<A>, in_flight: &InFlight) -> Option<Outcome>
where
    W: Write + Send + 'static,
    A: Responder,
{
    match frame.kind {
        Kind::Request if frame.id != CONNECTION_ID => start(frame, out, ctx, in_flight),
        Kind::Request => Some(refuse(out, "a request needs an id other than 0".into())),
        Kind::Cancel => {
            // A CANCEL for a request that already ended is ignored.
            if let Some(cancel) = in_flight.lock().unwrap().get(&frame.id) {
                cancel.store(true, Ordering::SeqCst);
            }
            None
        }
        Kind::Ping => match decode_nonce(&frame.payload) {
            Ok(nonce) => send(out, &pong_frame(nonce)),
            Err(error) => Some(refuse(out, format!("bad PING: {error}"))),
        },
        Kind::Hello => Some(refuse(out, "a second HELLO".into())),
        other => Some(refuse(
            out,
            format!("{other:?} frames are sent by the agent, not to it"),
        )),
    }
}

/// Starts a request thread, or answers at once when the request cannot run.
fn start<W, A>(frame: Frame, out: &Out<W>, ctx: &Arc<A>, in_flight: &InFlight) -> Option<Outcome>
where
    W: Write + Send + 'static,
    A: Responder,
{
    let id = frame.id;
    let request = match Request::from_json(&frame.payload) {
        Ok(request) => request,
        Err(error) => {
            return send(
                out,
                &ErrorReply::new(error.code(), error.to_string()).to_frame(id),
            )
        }
    };
    let cancel = {
        let mut map = in_flight.lock().unwrap();
        let refusal = if map.contains_key(&id) {
            Some(ErrorReply::new(
                ErrorCode::DuplicateId,
                format!("request {id} is still in flight"),
            ))
        } else if map.len() >= MAX_IN_FLIGHT {
            Some(ErrorReply::new(
                ErrorCode::Busy,
                format!("more than {MAX_IN_FLIGHT} requests in flight"),
            ))
        } else {
            None
        };
        if let Some(reply) = refusal {
            drop(map);
            return send(out, &reply.to_frame(id));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        map.insert(id, Arc::clone(&cancel));
        cancel
    };
    let (out_for_request, ctx, flights) = (out.clone(), Arc::clone(ctx), Arc::clone(in_flight));
    let spawned = thread::Builder::new()
        .name("request".into())
        .stack_size(REQUEST_STACK)
        .spawn(move || {
            let last = ctx.respond(id, request, &cancel, &out_for_request);
            // The id is free again before the last frame says so, so the
            // desktop may reuse it as soon as it reads that frame.
            flights.lock().unwrap().remove(&id);
            // A failed write means the peer is gone; the connection thread
            // sees that on its own.
            if let Ok(frame) = last {
                let _ = out_for_request.send(&frame);
            }
        });
    if spawned.is_err() {
        in_flight.lock().unwrap().remove(&id);
        let reply = ErrorReply::new(ErrorCode::Busy, "the agent cannot start another thread");
        return send(out, &reply.to_frame(id));
    }
    None
}
