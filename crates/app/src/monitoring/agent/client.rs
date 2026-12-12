//! The desktop's end of the agent protocol (`docs/API.md` §12) over any
//! byte stream: the `direct-streamlocal` channel, the stdio of
//! `senvakara-agent query`, or an in-memory pipe in the tests.
//!
//! - The handshake comes first and has its own time limit; an answer
//!   without the magic is not an agent, and what came instead is kept
//!   (cleaned, at most [`SAID_BYTES`]) so the caller can tell a forced
//!   command from "permission denied".
//! - After it, one reader task routes each frame to its request by id and
//!   one writer task sends whole frames, so requests share the stream.
//! - Frames are bounded both ways by the decoder and the encoder (1 MiB).
//!   A frame that breaks the protocol ends the connection and fails every
//!   open request.
//! - The client pings after [`IDLE_PING`] of silence and gives up
//!   [`PING_GRACE`] later (§12.7).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use senvakara_monitor_core::protocol::{
    cancel_frame, from_payload, ping_frame, Decoder, End, ErrorCode, ErrorReply, Frame, Hello,
    Kind, Mismatch, Older, Request, VersionRange, Welcome, CONNECTION_ID, SUPPORTED,
};
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::monitoring::hub::text;

/// Longest the agent may take to answer HELLO.
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest a one-shot request may wait for its answer.
pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// Silence after which the client sends PING.
pub(crate) const IDLE_PING: Duration = Duration::from_secs(15);
/// Silence after the PING after which the connection is dropped.
pub(crate) const PING_GRACE: Duration = Duration::from_secs(10);
/// Longest a stream may go without a frame.
pub(crate) const STREAM_IDLE: Duration = Duration::from_secs(45);
/// Longest the END after a CANCEL may take, whatever still comes before it.
pub(crate) const CANCEL_GRACE: Duration = Duration::from_secs(5);
/// Bytes of a non-agent answer kept for the reason sentence.
pub(crate) const SAID_BYTES: usize = 512;

/// Why a connection or a request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentError {
    /// The first answer was not an agent's (a forced command, a banner, the
    /// error text of `query`); `said` is what came, cleaned.
    NotAgent {
        said: String,
    },
    /// The stream ended; `said` is what came before it when it ended during
    /// the handshake.
    Closed {
        said: String,
    },
    /// The versions do not overlap.
    Mismatch {
        agent: String,
        accepts: VersionRange,
        older: Option<Older>,
    },
    /// The agent broke the protocol, or a request could not be framed.
    Protocol(String),
    Timeout,
    Cancelled,
    /// The agent answered ERROR.
    Remote {
        code: ErrorCode,
        message: String,
    },
    /// An answer that is not the JSON the method defines.
    BadAnswer(String),
}

impl AgentError {
    /// One plain sentence for a details line or the log. The agent's own
    /// words in it are data: one line, capped.
    pub(crate) fn sentence(&self) -> String {
        let sentence = match self {
            AgentError::NotAgent { .. } => {
                "Something other than the agent answered (a forced command or a banner)".into()
            }
            AgentError::Closed { .. } => "The connection to the agent ended".into(),
            AgentError::Mismatch { older, agent, .. } => match older {
                Some(Older::Agent) => format!("{agent} is older than this app: update the agent"),
                Some(Older::Desktop) => format!("{agent} is newer than this app: update Senvakara"),
                None => format!("{agent} speaks no protocol version this app speaks"),
            },
            AgentError::Protocol(why) => format!("The agent broke the protocol ({why})"),
            AgentError::Timeout => "The agent did not answer in time".into(),
            AgentError::Cancelled => "Cancelled".into(),
            AgentError::Remote { code, message } => match code {
                ErrorCode::Unauthorized => {
                    "The agent refused the saved write secret: set the agent up again".into()
                }
                ErrorCode::Busy => "The agent is busy: it serves its maximum of requests".into(),
                _ => format!("The agent refused the request ({message})"),
            },
            AgentError::BadAnswer(why) => format!("The agent's answer could not be read ({why})"),
        };
        text::line(&sentence, text::SHORT)
    }
}

/// What came instead of a frame, as one line of printable text.
pub(crate) fn clean(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(SAID_BYTES)]);
    let mut out = String::new();
    for c in text.chars() {
        out.push(if c.is_control() { ' ' } else { c });
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

enum Waiter {
    Once(oneshot::Sender<Result<Vec<u8>, AgentError>>),
    Stream(mpsc::Sender<Item>),
}

enum Item {
    Chunk(Vec<u8>),
    End(End),
    Failed(AgentError),
}

struct Shared {
    waiters: Mutex<HashMap<u32, Waiter>>,
    /// Why the connection ended; `None` while it is open.
    ended: Mutex<Option<AgentError>>,
    heard: Mutex<Instant>,
}

impl Shared {
    /// Ends the connection with `why` and fails every open request.
    fn end(&self, why: AgentError) {
        {
            let mut ended = self.ended.lock().unwrap();
            if ended.is_some() {
                return;
            }
            *ended = Some(why.clone());
        }
        let waiters: Vec<Waiter> = self
            .waiters
            .lock()
            .unwrap()
            .drain()
            .map(|(_, w)| w)
            .collect();
        for waiter in waiters {
            match waiter {
                Waiter::Once(tx) => {
                    let _ = tx.send(Err(why.clone()));
                }
                Waiter::Stream(tx) => {
                    let _ = tx.try_send(Item::Failed(why.clone()));
                }
            }
        }
    }
}

/// One open connection to an agent.
pub(crate) struct AgentClient {
    out: mpsc::Sender<Vec<u8>>,
    shared: Arc<Shared>,
    next_id: AtomicU32,
    tasks: Vec<AbortHandle>,
}

impl Drop for AgentClient {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Reads until the first whole frame; fails with what came instead.
async fn first_frame<R: AsyncRead + Unpin>(
    rd: &mut R,
    decoder: &mut Decoder,
) -> Result<Frame, AgentError> {
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match decoder.next_frame() {
            Ok(Some(frame)) => return Ok(frame),
            Ok(None) => {}
            Err(_) => return Err(AgentError::NotAgent { said: clean(&raw) }),
        }
        let read = rd.read(&mut buf).await.unwrap_or(0);
        if read == 0 {
            return Err(AgentError::Closed { said: clean(&raw) });
        }
        if raw.len() < SAID_BYTES {
            raw.extend_from_slice(&buf[..read.min(SAID_BYTES - raw.len())]);
        }
        decoder.push(&buf[..read]);
    }
}

/// The outcome of the first frame: the welcome, or why there is none.
fn welcomed(frame: Frame, said: impl Fn() -> String) -> Result<Welcome, AgentError> {
    match frame.kind {
        Kind::Welcome => {
            Welcome::decode(&frame.payload).map_err(|_| AgentError::NotAgent { said: said() })
        }
        Kind::Mismatch => {
            let mismatch = Mismatch::decode(&frame.payload)
                .map_err(|_| AgentError::NotAgent { said: said() })?;
            Err(AgentError::Mismatch {
                older: mismatch.older(SUPPORTED),
                agent: mismatch.agent,
                accepts: mismatch.agent_accepts,
            })
        }
        Kind::Error => match ErrorReply::decode(&frame.payload) {
            Ok(reply) => Err(AgentError::Remote {
                code: reply.code,
                message: reply.message,
            }),
            Err(_) => Err(AgentError::NotAgent { said: said() }),
        },
        _ => Err(AgentError::NotAgent { said: said() }),
    }
}

impl AgentClient {
    /// Says HELLO over `stream` and waits for the agent's answer.
    ///
    /// Fails with [`AgentError::NotAgent`] or [`AgentError::Closed`]
    /// (carrying what came instead), [`AgentError::Mismatch`], or
    /// [`AgentError::Timeout`] after [`HANDSHAKE_TIMEOUT`].
    pub(crate) async fn connect<S>(stream: S, client: &str) -> Result<AgentClient, AgentError>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let (mut rd, mut wr) = tokio::io::split(stream);
        let hello = Hello {
            accepts: SUPPORTED,
            client: client.to_string(),
        };
        let bytes = hello
            .to_frame()
            .encode()
            .map_err(|e| AgentError::Protocol(e.to_string()))?;
        let mut decoder = Decoder::new();
        let handshake = async {
            wr.write_all(&bytes).await.map_err(|_| AgentError::Closed {
                said: String::new(),
            })?;
            wr.flush().await.map_err(|_| AgentError::Closed {
                said: String::new(),
            })?;
            first_frame(&mut rd, &mut decoder).await
        };
        let frame = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake)
            .await
            .map_err(|_| AgentError::Timeout)??;
        let id = frame.id;
        welcomed(frame, String::new)?;
        if id != CONNECTION_ID {
            return Err(AgentError::Protocol(
                "the welcome carried a request id".into(),
            ));
        }

        let shared = Arc::new(Shared {
            waiters: Mutex::new(HashMap::new()),
            ended: Mutex::new(None),
            heard: Mutex::new(Instant::now()),
        });
        let (out, mut queue) = mpsc::channel::<Vec<u8>>(64);
        let writer = {
            let shared = shared.clone();
            tokio::spawn(async move {
                while let Some(bytes) = queue.recv().await {
                    let sent = async {
                        wr.write_all(&bytes).await?;
                        wr.flush().await
                    };
                    if sent.await.is_err() {
                        shared.end(AgentError::Closed {
                            said: String::new(),
                        });
                        return;
                    }
                }
                let _ = wr.shutdown().await;
            })
        };
        let reader = {
            let shared = shared.clone();
            tokio::spawn(async move { read_loop(rd, decoder, &shared).await })
        };
        let pinger = {
            let (shared, out) = (shared.clone(), out.clone());
            tokio::spawn(async move { ping_loop(&shared, &out).await })
        };
        Ok(AgentClient {
            out,
            shared,
            next_id: AtomicU32::new(1),
            tasks: vec![
                writer.abort_handle(),
                reader.abort_handle(),
                pinger.abort_handle(),
            ],
        })
    }

    /// Why the connection ended, `None` while it is open.
    pub(crate) fn ended(&self) -> Option<AgentError> {
        self.shared.ended.lock().unwrap().clone()
    }

    fn next_id(&self) -> u32 {
        loop {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            if id != CONNECTION_ID && !self.shared.waiters.lock().unwrap().contains_key(&id) {
                return id;
            }
        }
    }

    /// Registers `waiter` under a fresh id and sends `request` with it.
    async fn send(&self, request: &Request, waiter: Waiter) -> Result<u32, AgentError> {
        if let Some(why) = self.ended() {
            return Err(why);
        }
        let id = self.next_id();
        let bytes = request
            .to_frame(id)
            .encode()
            .map_err(|e| AgentError::Protocol(e.to_string()))?;
        self.shared.waiters.lock().unwrap().insert(id, waiter);
        if self.out.send(bytes).await.is_err() {
            self.shared.waiters.lock().unwrap().remove(&id);
            return Err(self.ended().unwrap_or(AgentError::Closed {
                said: String::new(),
            }));
        }
        Ok(id)
    }

    /// Sends `request` and reads its one RESPONSE as `T`.
    ///
    /// Fails with [`AgentError::Remote`] for an ERROR answer and
    /// [`AgentError::Timeout`] after `timeout`; a late answer is dropped.
    pub(crate) async fn call<T: DeserializeOwned>(
        &self,
        request: &Request,
        timeout: Duration,
    ) -> Result<T, AgentError> {
        let (tx, rx) = oneshot::channel();
        let id = self.send(request, Waiter::Once(tx)).await?;
        let answer = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(answer)) => answer?,
            Ok(Err(_)) => return Err(self.ended().unwrap_or(AgentError::Cancelled)),
            Err(_) => {
                self.shared.waiters.lock().unwrap().remove(&id);
                return Err(AgentError::Timeout);
            }
        };
        from_payload(&answer).map_err(|e| AgentError::BadAnswer(e.to_string()))
    }

    /// Sends a streamed `request` and hands each CHUNK, read as `T`, to
    /// `on_chunk` until END; returns the END. `on_chunk` returning false,
    /// or `cancel` turning true, sends CANCEL; a cancel then ends in
    /// [`AgentError::Cancelled`] at the END or [`CANCEL_GRACE`] later, so
    /// an agent that streams on after a CANCEL holds nobody.
    pub(crate) async fn stream<T: DeserializeOwned>(
        &self,
        request: &Request,
        mut cancel: watch::Receiver<bool>,
        mut on_chunk: impl FnMut(T) -> bool,
    ) -> Result<End, AgentError> {
        let (tx, mut rx) = mpsc::channel(32);
        let id = self.send(request, Waiter::Stream(tx)).await?;
        let mut stopped: Option<AgentError> = None;
        let mut stop_by: Option<Instant> = None;
        loop {
            let wait = stop_by.map_or(STREAM_IDLE, |at| {
                at.saturating_duration_since(Instant::now())
            });
            let item = tokio::select! {
                item = tokio::time::timeout(wait, rx.recv()) => item,
                changed = cancel.changed(), if stopped.is_none() => {
                    if changed.is_err() || *cancel.borrow() {
                        stopped = Some(AgentError::Cancelled);
                        stop_by = Some(Instant::now() + CANCEL_GRACE);
                        let _ = self.out.send(encoded(cancel_frame(id))).await;
                    }
                    continue;
                }
            };
            match item {
                Err(_) => {
                    self.shared.waiters.lock().unwrap().remove(&id);
                    return Err(stopped.unwrap_or(AgentError::Timeout));
                }
                Ok(None) => return Err(self.ended().unwrap_or(AgentError::Cancelled)),
                Ok(Some(Item::Failed(why))) => return Err(why),
                Ok(Some(Item::End(end))) => return stopped.map_or(Ok(end), Err),
                Ok(Some(Item::Chunk(payload))) => {
                    if stopped.is_some() {
                        continue;
                    }
                    let keep = match from_payload::<T>(&payload) {
                        Ok(chunk) => on_chunk(chunk),
                        Err(e) => {
                            stopped = Some(AgentError::BadAnswer(e.to_string()));
                            stop_by = Some(Instant::now() + CANCEL_GRACE);
                            false
                        }
                    };
                    if !keep {
                        let _ = self.out.send(encoded(cancel_frame(id))).await;
                        if stopped.is_none() {
                            // The caller has what it wants: the END that
                            // follows the CANCEL is a normal end.
                            drain_to_end(&mut rx).await;
                            return Ok(End::new(
                                senvakara_monitor_core::protocol::EndStatus::Cancelled,
                                "enough",
                            ));
                        }
                    }
                }
            }
        }
    }
}

/// Waits a short while for the END that follows a CANCEL, so the id is
/// free again; gives up quietly.
async fn drain_to_end(rx: &mut mpsc::Receiver<Item>) {
    let wait = async {
        while let Some(item) = rx.recv().await {
            if matches!(item, Item::End(_) | Item::Failed(_)) {
                return;
            }
        }
    };
    let _ = tokio::time::timeout(CANCEL_GRACE, wait).await;
}

/// A control frame as bytes; control frames always fit.
fn encoded(frame: Frame) -> Vec<u8> {
    frame.encode().unwrap_or_default()
}

/// Routes every frame to its request until the stream ends or breaks.
async fn read_loop<R: AsyncRead + Unpin>(mut rd: R, mut decoder: Decoder, shared: &Shared) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        loop {
            match decoder.next_frame() {
                Ok(Some(frame)) => {
                    *shared.heard.lock().unwrap() = Instant::now();
                    if let Err(why) = route(shared, frame).await {
                        shared.end(why);
                        return;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    shared.end(AgentError::Protocol(e.to_string()));
                    return;
                }
            }
        }
        let read = rd.read(&mut buf).await.unwrap_or(0);
        if read == 0 {
            let why = match decoder.finish() {
                Ok(()) => AgentError::Closed {
                    said: String::new(),
                },
                Err(e) => AgentError::Protocol(e.to_string()),
            };
            shared.end(why);
            return;
        }
        decoder.push(&buf[..read]);
    }
}

/// Hands one frame to the request it answers; fails for a frame that
/// breaks the protocol.
async fn route(shared: &Shared, frame: Frame) -> Result<(), AgentError> {
    let bad = |what: &str| AgentError::Protocol(what.to_string());
    match frame.kind {
        Kind::Pong => Ok(()),
        Kind::Error if frame.id == CONNECTION_ID => {
            let reply = ErrorReply::decode(&frame.payload).map_err(|e| bad(&e.to_string()))?;
            Err(AgentError::Remote {
                code: reply.code,
                message: reply.message,
            })
        }
        Kind::Response | Kind::Error => {
            let waiter = shared.waiters.lock().unwrap().remove(&frame.id);
            let answer = if frame.kind == Kind::Response {
                Ok(frame.payload)
            } else {
                let reply = ErrorReply::decode(&frame.payload).map_err(|e| bad(&e.to_string()))?;
                Err(AgentError::Remote {
                    code: reply.code,
                    message: reply.message,
                })
            };
            match waiter {
                Some(Waiter::Once(tx)) => {
                    let _ = tx.send(answer);
                }
                Some(Waiter::Stream(tx)) => {
                    let item = match answer {
                        Ok(_) => Item::Failed(bad("a RESPONSE to a streamed request")),
                        Err(why) => Item::Failed(why),
                    };
                    let _ = tx.send(item).await;
                }
                // A late answer to a request that timed out.
                None => {}
            }
            Ok(())
        }
        Kind::Chunk | Kind::End => {
            let item = if frame.kind == Kind::Chunk {
                Item::Chunk(frame.payload)
            } else {
                Item::End(End::decode(&frame.payload).map_err(|e| bad(&e.to_string()))?)
            };
            let tx = match shared.waiters.lock().unwrap().get(&frame.id) {
                Some(Waiter::Stream(tx)) => Some(tx.clone()),
                _ => None,
            };
            if matches!(item, Item::End(_)) {
                shared.waiters.lock().unwrap().remove(&frame.id);
            }
            if let Some(tx) = tx {
                let _ = tx.send(item).await;
            }
            Ok(())
        }
        _ => Err(bad("a frame kind the agent does not send")),
    }
}

/// Sends PING after [`IDLE_PING`] of silence and ends the connection
/// [`PING_GRACE`] later without any frame.
async fn ping_loop(shared: &Shared, out: &mpsc::Sender<Vec<u8>>) {
    let mut nonce = 0u64;
    let mut pinged: Option<Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let heard = *shared.heard.lock().unwrap();
        if pinged.is_some_and(|at| heard >= at) {
            pinged = None;
        }
        match pinged {
            Some(at) if at.elapsed() >= PING_GRACE => {
                shared.end(AgentError::Timeout);
                return;
            }
            Some(_) => {}
            None if heard.elapsed() >= IDLE_PING => {
                nonce = nonce.wrapping_add(1);
                pinged = Some(Instant::now());
                if out.send(encoded(ping_frame(nonce))).await.is_err() {
                    return;
                }
            }
            None => {}
        }
    }
}
