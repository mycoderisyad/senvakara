//! The desktop side of the agent against a fake agent over an in-memory
//! duplex (no host, no SSH): the handshake and its refusals, broken and
//! oversized frames, timeouts, a cancelled stream; then, through the App,
//! the rules push with the per-host secret, the events catch-up by cursor,
//! the fallback when no agent answers, history and the setup workflow.

pub(crate) mod app;
mod fake_hub;
mod handover;
mod hostile;
mod trust;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use senvakara_monitor_core::protocol::{
    answer_hello, decode_nonce, pong_frame, to_payload, AgentInfo, AlertChangeAnswer, Decoder, End,
    EndStatus, ErrorCode, ErrorReply, Event, EventsPage, Frame, Hello, HostRule, Kind, Mismatch,
    Older, Point, Request, Role, RuleSummary, RulesGetAnswer, RulesPutAnswer, SecretHash,
    SeriesChunk, StoreInfo, Tier, VersionRange, WriteAuth, MAX_FRAME_LEN, SUPPORTED,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::watch;

use super::client::{AgentClient, AgentError};
use crate::agentbin;
use fake_hub::FakeHub;

pub(crate) use super::transport::Finding;

/// How the fake agent behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Mode {
    #[default]
    Normal,
    /// Answers HELLO with MISMATCH: it speaks only a later protocol.
    Mismatch,
    /// A forced command or a login banner answers instead of the agent.
    Banner,
    /// Takes the HELLO and never answers.
    Silent,
    /// Welcomes, then takes requests without answering them.
    Deaf,
    /// Welcomes, then sends half of its first answer and hangs up.
    Truncate,
    /// Welcomes, then announces a frame longer than the protocol allows.
    Oversize,
    /// Streams one chunk of a series and waits for CANCEL.
    UntilCancel,
}

/// A fake agent: what it holds, what it was asked.
#[derive(Default)]
pub(crate) struct Fake {
    pub mode: Mutex<Mode>,
    pub seen: Mutex<Vec<Request>>,
    pub cancels: Mutex<u32>,
    /// The hash of the write secret it accepts; `None` accepts none.
    pub secret: Mutex<Option<SecretHash>>,
    pub rules: Mutex<(u64, Vec<HostRule>)>,
    pub events: Mutex<Vec<Event>>,
    /// A cursor `events.since` answers instead of the one after its page.
    pub lying_cursor: Mutex<Option<u64>>,
    pub points: Mutex<Vec<Point>>,
    /// Roles besides `collector` that `agent.info` names.
    pub roles: Mutex<Vec<Role>>,
    /// What the hub roles answer from.
    pub hub: FakeHub,
}

/// The signals the fake cannot feed, as the agent's `fed` would say.
fn fed(signal: &str) -> bool {
    signal != "service.state" && !signal.starts_with("security.")
}

impl Fake {
    pub(crate) fn new(mode: Mode) -> Arc<Fake> {
        let fake = Fake::default();
        *fake.mode.lock().unwrap() = mode;
        Arc::new(fake)
    }

    pub(crate) fn count(&self, method: &str) -> usize {
        let seen = self.seen.lock().unwrap();
        seen.iter().filter(|r| r.method() == method).count()
    }

    fn accepts(&self, auth: &WriteAuth) -> bool {
        self.secret
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|hash| hash.matches(&auth.secret))
    }

    /// Whether the role a `hub.*` method needs is on, as the agent's
    /// dispatch decides.
    fn has_role_for(&self, method: &str) -> bool {
        let roles = self.roles.lock().unwrap();
        let uptime = roles.contains(&Role::HubUptime);
        let errors = roles.contains(&Role::HubErrors);
        let errors_method = [
            "hub.projects.",
            "hub.issues.",
            "hub.events.",
            "hub.sourcemaps.",
        ]
        .iter()
        .any(|prefix| method.starts_with(prefix));
        match method {
            "hub.signals" => uptime || errors,
            _ if errors_method => errors,
            _ => uptime,
        }
    }

    fn answer(&self, request: Request, id: u32) -> Vec<Frame> {
        self.seen.lock().unwrap().push(request.clone());
        let response = |payload: Vec<u8>| Frame::new(Kind::Response, id, payload);
        let refused = || ErrorReply::new(ErrorCode::Unauthorized, "wrong secret").to_frame(id);
        match request {
            Request::AgentInfo => vec![response(
                to_payload(&AgentInfo {
                    version: agentbin::VERSION.into(),
                    protocol: SUPPORTED,
                    roles: [Role::Collector]
                        .into_iter()
                        .chain(self.roles.lock().unwrap().iter().copied())
                        .collect(),
                    uptime_secs: 60,
                    sample_interval_secs: 15,
                    store: StoreInfo {
                        bytes: 1,
                        cap_bytes: 2,
                        series: 3,
                    },
                })
                .unwrap(),
            )],
            Request::RulesGet => {
                let (version, rules) = self.rules.lock().unwrap().clone();
                let rules = rules
                    .iter()
                    .map(|r| RuleSummary {
                        id: r.rule.id.clone(),
                        version: r.rule.version,
                        signal: r.rule.signal.clone(),
                        enabled: r.rule.enabled,
                        supported: fed(r.rule.signal.as_str()),
                        muted_until_ms: r.rule.muted_until_ms,
                    })
                    .collect();
                let answer = RulesGetAnswer {
                    version,
                    rules,
                    states: Vec::new(),
                };
                vec![response(to_payload(&answer).unwrap())]
            }
            Request::RulesPut(params) => {
                if !self.accepts(&params.auth) {
                    return vec![refused()];
                }
                let unsupported = params
                    .rules
                    .iter()
                    .filter(|r| !fed(r.rule.signal.as_str()))
                    .map(|r| r.rule.id.clone())
                    .collect();
                let answer = RulesPutAnswer {
                    version: params.version,
                    rules: params.rules.len() as u32,
                    unsupported,
                };
                *self.rules.lock().unwrap() = (params.version, params.rules);
                vec![response(to_payload(&answer).unwrap())]
            }
            Request::EventsSince(params) => {
                let events: Vec<Event> = self
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|e| e.seq > params.cursor)
                    .take(params.limit as usize)
                    .cloned()
                    .collect();
                let next_cursor = self
                    .lying_cursor
                    .lock()
                    .unwrap()
                    .unwrap_or_else(|| events.last().map_or(params.cursor, |e| e.seq));
                let page = EventsPage {
                    events,
                    next_cursor,
                    dropped: 0,
                    cursor_reset: false,
                };
                vec![response(to_payload(&page).unwrap())]
            }
            Request::SeriesRead(_) => {
                let points = self.points.lock().unwrap().clone();
                let mut frames: Vec<Frame> = points
                    .chunks(4)
                    .map(|run| {
                        let chunk = SeriesChunk {
                            tier: Tier::Minute,
                            step_secs: 60,
                            points: run.to_vec(),
                        };
                        Frame::new(Kind::Chunk, id, to_payload(&chunk).unwrap())
                    })
                    .collect();
                frames.push(End::new(EndStatus::Complete, "").to_frame(id));
                frames
            }
            Request::AlertAck(params) if !self.accepts(&params.auth) => vec![refused()],
            Request::AlertMute(params) if !self.accepts(&params.auth) => vec![refused()],
            Request::AlertAck(_) | Request::AlertMute(_) => vec![response(
                to_payload(&AlertChangeAnswer { changed: 1 }).unwrap(),
            )],
            Request::Hub(hub) => {
                if !self.has_role_for(hub.method()) {
                    return vec![ErrorReply::new(ErrorCode::UnknownMethod, "role off").to_frame(id)];
                }
                if hub.auth().is_some_and(|auth| !self.accepts(auth)) {
                    return vec![refused()];
                }
                self.hub.answer(hub, id)
            }
            _ => vec![ErrorReply::new(ErrorCode::UnknownMethod, "not in the fake").to_frame(id)],
        }
    }
}

/// The desktop's end of a fresh connection to `fake`.
pub(crate) fn pair(fake: &Arc<Fake>) -> DuplexStream {
    let (near, far) = tokio::io::duplex(256 * 1024);
    tokio::spawn(serve(fake.clone(), far));
    near
}

async fn send(stream: &mut DuplexStream, frame: Frame) -> bool {
    stream.write_all(&frame.encode().unwrap()).await.is_ok()
}

/// Reads frames until one is whole; `None` at the end of the stream.
async fn next(stream: &mut DuplexStream, decoder: &mut Decoder) -> Option<Frame> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if let Some(frame) = decoder.next_frame().ok()? {
            return Some(frame);
        }
        let read = stream.read(&mut buf).await.ok()?;
        if read == 0 {
            return None;
        }
        decoder.push(&buf[..read]);
    }
}

async fn serve(fake: Arc<Fake>, mut stream: DuplexStream) {
    let mode = *fake.mode.lock().unwrap();
    let mut decoder = Decoder::new();
    if mode == Mode::Banner {
        let _ = stream
            .write_all(b"Welcome to Ubuntu 24.04 LTS\r\nThis account runs a forced command.\r\n")
            .await;
        return;
    }
    let Some(hello) = next(&mut stream, &mut decoder).await else {
        return;
    };
    let hello = Hello::decode(&hello.payload).unwrap();
    match mode {
        Mode::Silent => {
            while next(&mut stream, &mut decoder).await.is_some() {}
            return;
        }
        Mode::Mismatch => {
            let later = Mismatch {
                agent_accepts: VersionRange::new(7, 8),
                agent: "senvakara-agent 9.0.0".into(),
            };
            send(&mut stream, later.to_frame()).await;
            return;
        }
        _ => {}
    }
    send(
        &mut stream,
        answer_hello(SUPPORTED, "senvakara-agent test", &hello),
    )
    .await;
    while let Some(frame) = next(&mut stream, &mut decoder).await {
        match frame.kind {
            Kind::Request => {
                let request = Request::from_json(&frame.payload).unwrap();
                // A test may change how the agent answers while it runs.
                let mode = *fake.mode.lock().unwrap();
                match mode {
                    Mode::Deaf => fake.seen.lock().unwrap().push(request),
                    Mode::Truncate => {
                        let bytes = fake.answer(request, frame.id)[0].encode().unwrap();
                        let _ = stream.write_all(&bytes[..bytes.len() / 2]).await;
                        return;
                    }
                    Mode::Oversize => {
                        let _ = stream.write_all(&(MAX_FRAME_LEN + 1).to_le_bytes()).await;
                    }
                    Mode::UntilCancel => {
                        let frames = fake.answer(request, frame.id);
                        send(&mut stream, frames[0].clone()).await;
                    }
                    _ => {
                        for answer in fake.answer(request, frame.id) {
                            send(&mut stream, answer).await;
                        }
                    }
                }
            }
            Kind::Ping => {
                let nonce = decode_nonce(&frame.payload).unwrap();
                send(&mut stream, pong_frame(nonce)).await;
            }
            Kind::Cancel => {
                *fake.cancels.lock().unwrap() += 1;
                send(
                    &mut stream,
                    End::new(EndStatus::Cancelled, "").to_frame(frame.id),
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn connect(fake: &Arc<Fake>) -> Result<AgentClient, AgentError> {
    AgentClient::connect(pair(fake), "senvakara/test").await
}

pub(super) fn point(ts: i64, value: i64) -> Point {
    Point {
        ts,
        min: value,
        max: value,
        mean: value as f64,
        count: 1,
    }
}

#[tokio::test]
async fn a_welcomed_client_gets_the_answer_to_each_request() {
    let fake = Fake::new(Mode::Normal);
    let client = connect(&fake).await.unwrap();
    let info: AgentInfo = client
        .call(&Request::AgentInfo, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(info.version, agentbin::VERSION);
    let again: AgentInfo = client
        .call(&Request::AgentInfo, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(again.store.series, 3);
    assert_eq!(fake.count("agent.info"), 2);
    assert!(client.ended().is_none());
}

#[tokio::test]
async fn a_mismatch_says_which_side_to_update() {
    let error = connect(&Fake::new(Mode::Mismatch)).await.err().unwrap();
    let AgentError::Mismatch { older, agent, .. } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(*older, Some(Older::Desktop));
    assert_eq!(agent, "senvakara-agent 9.0.0");
    assert!(
        error.sentence().contains("update Senvakara"),
        "{}",
        error.sentence()
    );
}

#[tokio::test]
async fn a_banner_is_not_taken_for_an_agent_and_its_words_are_kept() {
    let error = connect(&Fake::new(Mode::Banner)).await.err().unwrap();
    let said = match &error {
        AgentError::NotAgent { said } | AgentError::Closed { said } => said.clone(),
        other => panic!("{other:?}"),
    };
    assert!(said.contains("Welcome to Ubuntu"), "{said}");
    assert!(!said.contains('\r') && !said.contains('\n'), "{said}");
}

#[tokio::test(start_paused = true)]
async fn an_agent_that_never_answers_the_hello_times_out() {
    let error = connect(&Fake::new(Mode::Silent)).await.err().unwrap();
    assert_eq!(error, AgentError::Timeout);
}

#[tokio::test(start_paused = true)]
async fn a_request_without_an_answer_times_out_and_the_client_stays_usable() {
    let fake = Fake::new(Mode::Deaf);
    let client = connect(&fake).await.unwrap();
    let late = client
        .call::<AgentInfo>(&Request::AgentInfo, Duration::from_secs(3))
        .await;
    assert_eq!(late.err(), Some(AgentError::Timeout));
    assert!(client.ended().is_none());
    assert_eq!(fake.count("agent.info"), 1);
}

#[tokio::test]
async fn a_frame_cut_short_ends_the_connection() {
    let client = connect(&Fake::new(Mode::Truncate)).await.unwrap();
    let error = client
        .call::<AgentInfo>(&Request::AgentInfo, Duration::from_secs(5))
        .await
        .err()
        .unwrap();
    assert!(
        matches!(error, AgentError::Closed { .. } | AgentError::Protocol(_)),
        "{error:?}"
    );
    assert!(client.ended().is_some());
    // Nothing more goes out on a connection that ended.
    let after = client
        .call::<AgentInfo>(&Request::AgentInfo, Duration::from_secs(5))
        .await;
    assert!(after.is_err());
}

#[tokio::test]
async fn an_oversized_frame_is_refused_before_it_is_read() {
    let client = connect(&Fake::new(Mode::Oversize)).await.unwrap();
    let error = client
        .call::<AgentInfo>(&Request::AgentInfo, Duration::from_secs(5))
        .await
        .err()
        .unwrap();
    assert!(matches!(error, AgentError::Protocol(_)), "{error:?}");
    assert!(matches!(client.ended(), Some(AgentError::Protocol(_))));
}

#[tokio::test]
async fn a_stream_the_reader_has_enough_of_is_cancelled() {
    let fake = Fake::new(Mode::UntilCancel);
    *fake.points.lock().unwrap() = (0..12).map(|i| point(60 * i, i)).collect();
    let client = connect(&fake).await.unwrap();
    let (_keep, cancel) = watch::channel(false);
    let mut chunks = 0;
    let request = Request::SeriesRead(senvakara_monitor_core::protocol::SeriesReadParams {
        name: "host/cpu.percent".into(),
        from: 0,
        to: 3600,
        tier: Default::default(),
    });
    let end = client
        .stream(&request, cancel, |_: SeriesChunk| {
            chunks += 1;
            false
        })
        .await
        .unwrap();
    assert_eq!(chunks, 1);
    assert_eq!(end.status, EndStatus::Cancelled);
    assert_eq!(*fake.cancels.lock().unwrap(), 1);
    // The id is free again: the next request is answered.
    *fake.mode.lock().unwrap() = Mode::Normal;
    assert!(client.ended().is_none());
}

#[tokio::test]
async fn a_cancel_from_the_caller_stops_a_stream() {
    let fake = Fake::new(Mode::UntilCancel);
    *fake.points.lock().unwrap() = (0..12).map(|i| point(60 * i, i)).collect();
    let client = Arc::new(connect(&fake).await.unwrap());
    let (stop, cancel) = watch::channel(false);
    let request = Request::SeriesRead(senvakara_monitor_core::protocol::SeriesReadParams {
        name: "host/cpu.percent".into(),
        from: 0,
        to: 3600,
        tier: Default::default(),
    });
    let reader = {
        let client = client.clone();
        tokio::spawn(async move { client.stream(&request, cancel, |_: SeriesChunk| true).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    stop.send_replace(true);
    let outcome = reader.await.unwrap();
    assert_eq!(outcome.err(), Some(AgentError::Cancelled));
    assert_eq!(*fake.cancels.lock().unwrap(), 1);
}

#[test]
fn a_remote_refusal_of_the_secret_names_the_next_step() {
    let error = AgentError::Remote {
        code: ErrorCode::Unauthorized,
        message: "wrong secret".into(),
    };
    assert!(
        error.sentence().contains("set the agent up again"),
        "{}",
        error.sentence()
    );
}
