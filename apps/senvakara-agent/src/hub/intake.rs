//! The intake listener: the hub's only TCP listener, on
//! `<intake_bind>:<intake_port>` (loopback by default) behind the
//! operator's TLS reverse proxy or tunnel. On a bind that is not loopback
//! only loopback and the trusted proxies may connect; anyone else is closed
//! unread. It serves two path prefixes and nothing else:
//!
//! - `/hb/<token>`: heartbeat pings (`hub_uptime`, MON-IMPL-44);
//! - `/api/<project>/envelope/`: error envelopes from Sentry SDKs
//!   (`hub_errors`, MON-IMPL-46);
//! - `/api/0/organizations/<org>/chunk-upload/` and
//!   `.../artifactbundle/assemble/`: source map uploads of the bundler
//!   plugins (`hub_errors`, MON-IMPL-50).
//!
//! Blocking, no framework: one accept thread hands each connection to a
//! fixed pool of workers (`intake_workers`, 2) through a bounded queue
//! (`intake_queue`, 16). When every worker is busy and the queue is full,
//! the connection goes to one refuser thread (queue of 32) that answers
//! 503 with `Retry-After: 5`; past that queue too, it is closed unread.
//! One request per connection, always `Connection: close`. The head must
//! arrive within 10 s and the whole request within 30 s; a client known
//! from `X-Forwarded-For` has one request in the workers at a time, a
//! second answers 429 unread.
//!
//! Memory: each worker holds an 8 KiB read buffer, at most `max_body + 1`
//! bytes of body (512 KiB) and the decoded envelope (at most 1 MiB,
//! `events::limits`), so two workers stay under 4 MiB for events. An
//! upload request holds up to 8 MiB of chunks, and an assembly the bundle
//! (32 MiB) and one map at a time (32 MiB) with its parse. The rate
//! limiters track at most 4,096 addresses and 4,096 keys each.

mod beat;
mod events;
mod http;
mod upload;

use std::collections::HashSet;
use std::io::{BufReader, Read};
use std::net::{IpAddr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{sync_channel, Receiver, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use senvakara_monitor_core::envelope::{Answer, Limits, ProjectKey, RateLimiter};
use senvakara_monitor_core::protocol::Role;

use self::http::{DeadlineReader, HttpError, Request};
use super::heartbeat::TokenTable;
use super::{log, Hub, HubConfig};

/// Read buffer of a connection.
const READ_BUFFER: usize = 8 * 1024;
const ACCEPT_STACK: usize = 128 * 1024;
const WORKER_STACK: usize = 512 * 1024;
/// How long one read or write may wait.
const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the head of a request may take to arrive: at most 32 KiB, so
/// a client still sending it after this is holding a worker on purpose.
const HEAD_DEADLINE: Duration = Duration::from_secs(10);
/// How long one whole request may take to arrive.
const REQUEST_DEADLINE: Duration = Duration::from_secs(30);
/// Longest gentle close, and most bytes dropped during it.
const LINGER_TIME: Duration = Duration::from_secs(1);
const LINGER_BYTES: usize = 1024 * 1024;
/// Connections waiting for their 503 when the listener is full.
const BUSY_QUEUE: usize = 32;
const BUSY_STACK: usize = 64 * 1024;
/// How long a 503 may take to write, and its gentle close.
const BUSY_TIMEOUT: Duration = Duration::from_millis(250);

/// The time-outs, shorter in tests.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timing {
    pub(crate) io: Duration,
    pub(crate) head: Duration,
    pub(crate) deadline: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            io: IO_TIMEOUT,
            head: HEAD_DEADLINE,
            deadline: REQUEST_DEADLINE,
        }
    }
}

/// What the workers share.
pub(crate) struct Intake {
    hub: Arc<Hub>,
    timing: Timing,
    /// Rate state of `/hb/`.
    beat_rate: Mutex<RateLimiter>,
    tokens: Mutex<TokenTable>,
    /// Rate state of `/api/`: per address and per project key.
    event_rate: Mutex<RateLimiter>,
    /// Rate state of source map uploads, per address.
    upload_rate: Mutex<RateLimiter>,
    limits: Limits,
    /// The project keys and the key generation they were read at.
    keys: Mutex<(Option<u64>, Vec<ProjectKey>)>,
    /// Monotonic origin of the rate limiters' clock.
    started: Instant,
    /// Requests in the workers per forwarded client.
    clients: ClientSlots,
}

/// Requests being answered per client address known from
/// `X-Forwarded-For`: one at a time, so one client cannot hold every
/// worker with bodies it never finishes. A client that is the peer itself
/// (the proxy, when forwarded addresses are not trusted) is not counted:
/// every request would share it. At most one entry per worker.
#[derive(Default)]
struct ClientSlots {
    busy: Mutex<HashSet<IpAddr>>,
}

/// A client's place in [`ClientSlots`], given back when dropped.
struct ClientSlot<'a> {
    slots: &'a ClientSlots,
    client: Option<IpAddr>,
}

impl ClientSlots {
    /// The client's slot; `None` while it has a request in a worker.
    fn enter(&self, client: IpAddr, peer: IpAddr) -> Option<ClientSlot<'_>> {
        if client == peer {
            return Some(ClientSlot {
                slots: self,
                client: None,
            });
        }
        // `then`, not `then_some`: a slot built and dropped here would
        // free the client's other request.
        let entered = self.busy.lock().unwrap().insert(client);
        entered.then(|| ClientSlot {
            slots: self,
            client: Some(client),
        })
    }
}

impl Drop for ClientSlot<'_> {
    fn drop(&mut self) {
        if let Some(client) = self.client {
            self.slots.busy.lock().unwrap().remove(&client);
        }
    }
}

impl Intake {
    fn new(hub: Arc<Hub>, timing: Timing) -> Self {
        Self {
            hub,
            timing,
            beat_rate: Mutex::new(RateLimiter::new()),
            tokens: Mutex::new(TokenTable::default()),
            event_rate: Mutex::new(RateLimiter::new()),
            upload_rate: Mutex::new(RateLimiter::new()),
            limits: events::limits(),
            keys: Mutex::new((None, Vec::new())),
            started: Instant::now(),
            clients: ClientSlots::default(),
        }
    }

    /// The project keys, read again after any key change.
    fn keys(&self) -> Vec<ProjectKey> {
        let generation = self.hub.keys_generation();
        let mut cached = self.keys.lock().unwrap();
        if cached.0 != Some(generation) {
            *cached = (Some(generation), self.hub.project_keys());
        }
        cached.1.clone()
    }

    /// Milliseconds since the listener started, for the rate limiters.
    fn rate_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// Binds `<intake_bind>:<intake_port>` and starts serving.
///
/// Fails when the port cannot be bound or a thread cannot start.
pub(crate) fn start(hub: &Arc<Hub>) -> std::io::Result<SocketAddr> {
    let config = &hub.config;
    let listener = TcpListener::bind((config.intake_bind, config.intake_port))?;
    serve(Arc::clone(hub), listener, Timing::default())
}

/// Serves `listener` with `intake_workers` workers and a queue of
/// `intake_queue` connections.
pub(crate) fn serve(
    hub: Arc<Hub>,
    listener: TcpListener,
    timing: Timing,
) -> std::io::Result<SocketAddr> {
    let address = listener.local_addr()?;
    let (workers, queue) = (hub.config.intake_workers, hub.config.intake_queue);
    let config = hub.config.clone();
    let intake = Arc::new(Intake::new(hub, timing));
    let (sender, receiver) = sync_channel::<TcpStream>(queue);
    let receiver = Arc::new(Mutex::new(receiver));
    for number in 0..workers {
        let intake = Arc::clone(&intake);
        let receiver = Arc::clone(&receiver);
        thread::Builder::new()
            .name(format!("hub-intake-{number}"))
            .stack_size(WORKER_STACK)
            .spawn(move || work(&intake, &receiver))?;
    }
    let (refuse, refused) = sync_channel::<TcpStream>(BUSY_QUEUE);
    thread::Builder::new()
        .name("hub-intake-busy".to_owned())
        .stack_size(BUSY_STACK)
        .spawn(move || {
            for stream in refused {
                busy(&stream);
            }
        })?;
    thread::Builder::new()
        .name("hub-intake".to_owned())
        .stack_size(ACCEPT_STACK)
        .spawn(move || {
            for stream in listener.incoming() {
                let stream = match stream {
                    Ok(stream) => stream,
                    Err(error) => {
                        // Out of descriptors, mostly: wait instead of
                        // spinning.
                        log(format_args!("the intake listener cannot accept: {error}"));
                        thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                };
                // Not the proxy: closed unread, as a firewall would.
                let accepted = stream
                    .peer_addr()
                    .is_ok_and(|peer| config.accepts_peer(peer.ip()));
                if !accepted {
                    continue;
                }
                match sender.try_send(stream) {
                    Ok(()) => {}
                    Err(TrySendError::Full(stream)) => {
                        // Past this queue too the connection is dropped.
                        let _ = refuse.try_send(stream);
                    }
                    Err(TrySendError::Disconnected(_)) => return,
                }
            }
        })?;
    Ok(address)
}

fn work(intake: &Intake, receiver: &Mutex<Receiver<TcpStream>>) {
    loop {
        let next = receiver.lock().unwrap().recv();
        match next {
            Ok(stream) => handle(intake, &stream),
            Err(_) => return,
        }
    }
}

/// Every worker is busy and the queue is full.
fn busy(stream: &TcpStream) {
    let mut answer = http::plain(503, "");
    answer.headers.push(("Retry-After", "5".to_owned()));
    let _ = stream.set_write_timeout(Some(BUSY_TIMEOUT));
    let mut out = stream;
    if http::write_answer(&mut out, &answer, false).is_ok() {
        linger(stream, BUSY_TIMEOUT);
    }
}

/// Reads one request, answers it and closes the connection.
fn handle(intake: &Intake, stream: &TcpStream) {
    let Ok(peer) = stream.peer_addr() else {
        return;
    };
    let _ = stream.set_write_timeout(Some(intake.timing.io));
    let _ = stream.set_nodelay(true);
    let started = Instant::now();
    let source = DeadlineReader {
        stream,
        io_timeout: intake.timing.io,
        deadline: started + intake.timing.head.min(intake.timing.deadline),
    };
    let mut reader = BufReader::with_capacity(READ_BUFFER, source);
    let mut out = stream;
    let (answer, head_only) = match http::read_head(&mut reader) {
        Ok(request) => {
            reader.get_mut().deadline = started + intake.timing.deadline;
            let client = client_address(peer.ip(), &request, &intake.hub.config);
            let answer = match intake.clients.enter(client, peer.ip()) {
                Some(_slot) => route(intake, &request, client, &mut reader, &mut out),
                None => {
                    let mut answer = http::plain(429, "");
                    answer.headers.push(("Retry-After", "1".to_owned()));
                    Some(answer)
                }
            };
            (answer, request.method == "HEAD")
        }
        Err(error) => match error.status() {
            Some(status) => (Some(http::plain(status, "")), false),
            None => return,
        },
    };
    if let Some(answer) = answer {
        if http::write_answer(&mut out, &answer, head_only).is_ok() {
            linger(stream, LINGER_TIME);
        }
    }
}

/// Closes gently: stops writing, then reads and drops what the client is
/// still sending (a body that was refused unread) for a bounded time, so
/// the close is not a reset that could destroy the answer in flight.
fn linger(stream: &TcpStream, longest: Duration) {
    let _ = stream.shutdown(Shutdown::Write);
    let until = Instant::now() + longest;
    let mut left = LINGER_BYTES;
    let mut sink = [0u8; 4096];
    let mut input = stream;
    while left > 0 {
        let time = until.saturating_duration_since(Instant::now());
        if time.is_zero() || input.set_read_timeout(Some(time)).is_err() {
            return;
        }
        match input.read(&mut sink) {
            Ok(0) | Err(_) => return,
            Ok(read) => left = left.saturating_sub(read),
        }
    }
}

/// The answer of a path; `None` when the client is gone.
fn route(
    intake: &Intake,
    request: &Request,
    client: IpAddr,
    reader: &mut BufReader<DeadlineReader<'_>>,
    out: &mut &TcpStream,
) -> Option<Answer> {
    let hub = &intake.hub;
    let path = request.path();
    let found = if path.starts_with("/hb/") && hub.has(Role::HubUptime) {
        beat::answer(intake, request, client, reader, out)
    } else if upload::is_upload_path(path) && hub.has(Role::HubErrors) {
        upload::answer(intake, request, client, reader, out)
    } else if path.starts_with("/api/") && hub.has(Role::HubErrors) {
        events::answer(intake, request, client, reader, out)
    } else {
        Ok(http::plain(404, ""))
    };
    match found {
        Ok(answer) => Some(answer),
        Err(error) => error.status().map(|status| http::plain(status, "")),
    }
}

/// The client's address: the socket's peer, or with
/// `intake_trust_forwarded_for` on and a peer among the trusted proxies,
/// the right-most `X-Forwarded-For` entry that is not itself a trusted
/// proxy. A proxy appends the address it accepted the connection from to
/// the end of the list; every entry left of the first proxy's came from
/// the client and can be forged, so it is never read. An entry that is not
/// an address ([`forwarded_address`]) leaves the peer.
pub(crate) fn client_address(peer: IpAddr, request: &Request, config: &HubConfig) -> IpAddr {
    if !config.trust_forwarded_for || !config.is_proxy(peer) {
        return peer;
    }
    let entries: Vec<&str> = request
        .headers_named("x-forwarded-for")
        .flat_map(|list| list.split(','))
        .map(str::trim)
        .collect();
    let mut client = peer;
    for entry in entries.iter().rev() {
        let Some(address) = forwarded_address(entry) else {
            return peer;
        };
        client = address.to_canonical();
        if !config.is_proxy(client) {
            return client;
        }
    }
    client
}

/// An `X-Forwarded-For` entry as an address: bare, with a port
/// (`203.0.113.9:443`, `[2001:db8::1]:443`, as some proxies write it) or
/// an IPv6 address in brackets.
fn forwarded_address(entry: &str) -> Option<IpAddr> {
    if let Ok(address) = entry.parse::<IpAddr>() {
        return Some(address);
    }
    if let Ok(socket) = entry.parse::<SocketAddr>() {
        return Some(socket.ip());
    }
    let inner = entry.strip_prefix('[')?.strip_suffix(']')?;
    inner.parse::<Ipv6Addr>().ok().map(IpAddr::V6)
}

/// Sends `100 Continue` when the client waits for it, then reads the
/// body up to `cap` (keeping one byte more to tell it was too large).
pub(crate) fn read_body(
    request: &Request,
    reader: &mut BufReader<DeadlineReader<'_>>,
    out: &mut &TcpStream,
    cap: usize,
) -> Result<Vec<u8>, HttpError> {
    let kind = request.body_kind()?;
    if request.expects_continue()? && kind != http::BodyKind::Empty {
        http::write_continue(out).map_err(|_| HttpError::Gone)?;
    }
    http::read_body(reader, kind, cap)
}

#[cfg(test)]
pub(crate) mod tests;
