//! Conversations with the server over in-memory pipes, so they run on any
//! system. The Unix socket itself is not exercised here.

use std::io::{pipe, PipeWriter, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use senvakara_monitor_core::protocol::{
    cancel_frame, decode_nonce, from_payload, ping_frame, AgentInfo, Decoder, End, EndStatus,
    ErrorCode, ErrorReply, EventsPage, EventsSinceParams, Frame, Hello, Kind, Mismatch, Request,
    SeriesChunk, SeriesList, SeriesReadParams, TierChoice, VersionRange, Welcome,
};

use super::*;
use crate::clock::ManualClock;
use crate::collector::Sample;
use crate::store::{StoreOptions, Tick};

/// A quarter-hour boundary (1 800 000 000 is a multiple of 900).
const T0: i64 = 1_800_000_000;
const POINTS: usize = 48 * 60 * 4;

struct Peer {
    to_agent: PipeWriter,
    frames: Receiver<Result<Frame, String>>,
    agent: JoinHandle<Outcome>,
}

/// A store holding 48 h of one series at 15 s and one sample of another.
fn store() -> Store {
    let mut store = Store::open_in_memory(StoreOptions::default()).unwrap();
    let mut ticks: Vec<Tick> = (0..POINTS as i64)
        .map(|i| Tick {
            ts: T0 + 15 * i,
            samples: vec![Sample::new("host.cpu.user", i)],
        })
        .collect();
    ticks[0].samples.push(Sample::new("host.load1", 42));
    store.insert(&ticks).unwrap();
    store
}

fn connect() -> Peer {
    let (agent_reads, to_agent) = pipe().unwrap();
    let (mut from_agent, agent_writes) = pipe().unwrap();
    let clock = Arc::new(ManualClock::new(T0 + 2 * 86_400));
    let ctx = Arc::new(Context::new(
        Arc::new(Mutex::new(store())),
        clock,
        vec![Role::Collector],
    ));
    let agent = thread::spawn(move || serve_connection(agent_reads, agent_writes, ctx));
    let (sender, frames) = mpsc::channel();
    thread::spawn(move || {
        let mut decoder = Decoder::new();
        let mut buf = [0u8; 4096];
        loop {
            let read = match from_agent.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(read) => read,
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
    });
    Peer {
        to_agent,
        frames,
        agent,
    }
}

impl Peer {
    fn send(&mut self, frame: &Frame) {
        self.to_agent.write_all(&frame.encode().unwrap()).unwrap();
    }

    fn next(&self) -> Frame {
        self.frames
            .recv_timeout(Duration::from_secs(20))
            .expect("a frame from the agent")
            .expect("a well-formed frame")
    }

    fn assert_closed(self) -> Outcome {
        assert_eq!(
            self.frames.recv_timeout(Duration::from_secs(20)).err(),
            Some(RecvTimeoutError::Disconnected)
        );
        drop(self.to_agent);
        self.agent.join().unwrap()
    }

    fn hello(&mut self, min: u16, max: u16) -> Frame {
        let hello = Hello {
            accepts: VersionRange::new(min, max),
            client: "senvakara/test".into(),
        };
        self.send(&hello.to_frame());
        self.next()
    }

    fn welcomed() -> Self {
        let mut peer = connect();
        let frame = peer.hello(1, 1);
        assert_eq!(frame.kind, Kind::Welcome);
        assert_eq!(Welcome::decode(&frame.payload).unwrap().version, 1);
        peer
    }

    fn request(&mut self, id: u32, request: &Request) {
        self.send(&request.to_frame(id));
    }

    fn error(frame: &Frame) -> ErrorReply {
        assert_eq!(frame.kind, Kind::Error, "{frame:?}");
        ErrorReply::decode(&frame.payload).unwrap()
    }
}

fn read_all(name: &str) -> Request {
    Request::SeriesRead(SeriesReadParams {
        name: name.into(),
        from: T0,
        to: T0 + 2 * 86_400,
        tier: TierChoice::Raw,
    })
}

#[test]
fn after_the_handshake_requests_ping_and_events_are_answered_by_id() {
    let mut peer = Peer::welcomed();
    peer.request(7, &Request::AgentInfo);
    let frame = peer.next();
    assert_eq!((frame.kind, frame.id), (Kind::Response, 7));
    let info: AgentInfo = from_payload(&frame.payload).unwrap();
    assert_eq!(info.roles, [Role::Collector]);
    assert_eq!(info.protocol, VersionRange::new(1, 1));
    assert_eq!((info.uptime_secs, info.store.series), (0, 2));
    assert!(info.store.bytes > 0);

    peer.request(8, &Request::SeriesList);
    let list: SeriesList = from_payload(&peer.next().payload).unwrap();
    assert_eq!(list.series[1].name, "host.load1");

    peer.send(&ping_frame(99));
    let pong = peer.next();
    assert_eq!(
        (pong.kind, decode_nonce(&pong.payload).unwrap()),
        (Kind::Pong, 99)
    );

    peer.request(
        9,
        &Request::EventsSince(EventsSinceParams {
            cursor: 0,
            limit: 10,
        }),
    );
    let page: EventsPage = from_payload(&peer.next().payload).unwrap();
    assert!(page.events.is_empty());
    drop(peer.to_agent);
    assert_eq!(peer.agent.join().unwrap(), Outcome::Closed);
}

#[test]
fn a_series_read_streams_chunks_closed_by_end() {
    let mut peer = Peer::welcomed();
    peer.request(3, &read_all("host.cpu.user"));
    let mut points = Vec::new();
    loop {
        let frame = peer.next();
        assert_eq!(frame.id, 3);
        if frame.kind == Kind::End {
            assert_eq!(
                End::decode(&frame.payload).unwrap().status,
                EndStatus::Complete
            );
            break;
        }
        assert_eq!(frame.kind, Kind::Chunk);
        let chunk: SeriesChunk = from_payload(&frame.payload).unwrap();
        assert_eq!(chunk.step_secs, 15);
        points.extend(chunk.points);
    }
    assert_eq!(points.len(), POINTS);
    assert!(points.windows(2).all(|w| w[1].ts == w[0].ts + 15));
    assert_eq!(points[100].mean, 100.0);
}

#[test]
fn a_cancelled_read_ends_with_status_cancelled_and_the_connection_goes_on() {
    let mut peer = Peer::welcomed();
    // Sent back to back, before reading: the stream cannot finish first,
    // because its chunks do not fit in the pipe.
    peer.request(4, &read_all("host.cpu.user"));
    peer.send(&cancel_frame(4));
    let mut points = 0;
    let end = loop {
        let frame = peer.next();
        match frame.kind {
            Kind::Chunk => {
                points += from_payload::<SeriesChunk>(&frame.payload)
                    .unwrap()
                    .points
                    .len()
            }
            Kind::End => break End::decode(&frame.payload).unwrap(),
            other => panic!("unexpected {other:?}"),
        }
    };
    assert_eq!(end.status, EndStatus::Cancelled);
    assert!(points < POINTS, "{points} points before the cancel");
    // A CANCEL for an id that has ended is ignored.
    peer.send(&cancel_frame(4));
    peer.request(4, &Request::AgentInfo);
    assert_eq!(peer.next().kind, Kind::Response);
}

#[test]
fn a_duplicate_id_in_flight_and_too_many_requests_are_refused() {
    let mut peer = Peer::welcomed();
    for id in 1..=33 {
        peer.request(id, &read_all("host.cpu.user"));
    }
    peer.request(1, &Request::AgentInfo);
    for id in 1..=32 {
        peer.send(&cancel_frame(id));
    }
    let (mut ended, mut busy, mut duplicate) = (0, false, false);
    while ended < 32 || !busy || !duplicate {
        let frame = peer.next();
        match frame.kind {
            Kind::End => ended += 1,
            Kind::Error if frame.id == 33 => {
                busy = Peer::error(&frame).code == ErrorCode::Busy;
            }
            Kind::Error if frame.id == 1 => {
                duplicate = Peer::error(&frame).code == ErrorCode::DuplicateId;
            }
            Kind::Chunk => {}
            other => panic!("unexpected {other:?} for {}", frame.id),
        }
    }
}

#[test]
fn bad_requests_get_an_error_on_their_own_id() {
    let mut peer = Peer::welcomed();
    peer.send(&Frame::new(
        Kind::Request,
        1,
        br#"{"method":"rules.drop"}"#.to_vec(),
    ));
    assert_eq!(Peer::error(&peer.next()).code, ErrorCode::UnknownMethod);
    peer.send(&Frame::new(Kind::Request, 2, b"{oops".to_vec()));
    assert_eq!(Peer::error(&peer.next()).code, ErrorCode::BadParams);
    peer.request(3, &read_all("no.such.series"));
    let reply = Peer::error(&peer.next());
    assert_eq!(reply.code, ErrorCode::NotFound);
    assert!(reply.message.contains("no.such.series"));
    let backwards = Request::SeriesRead(SeriesReadParams {
        name: "host.load1".into(),
        from: 10,
        to: 5,
        tier: TierChoice::Auto,
    });
    peer.request(4, &backwards);
    assert_eq!(Peer::error(&peer.next()).code, ErrorCode::BadParams);
    // A request on the connection id ends the connection.
    peer.request(0, &Request::AgentInfo);
    let frame = peer.next();
    assert_eq!(
        (frame.id, Peer::error(&frame).code),
        (0, ErrorCode::Protocol)
    );
    assert!(matches!(peer.assert_closed(), Outcome::Protocol(_)));
}

#[test]
fn a_version_mismatch_is_answered_with_the_supported_range_and_closed() {
    let mut peer = connect();
    let frame = peer.hello(2, 3);
    assert_eq!(frame.kind, Kind::Mismatch);
    let mismatch = Mismatch::decode(&frame.payload).unwrap();
    assert_eq!(mismatch.agent_accepts, VersionRange::new(1, 1));
    assert!(mismatch.agent.starts_with("senvakara-agent "));
    assert_eq!(peer.assert_closed(), Outcome::Mismatch);
}

#[test]
fn garbage_or_a_request_before_hello_ends_the_connection() {
    let mut peer = connect();
    peer.to_agent.write_all(b"forced-command\n").unwrap();
    let frame = peer.next();
    assert_eq!(
        (frame.id, Peer::error(&frame).code),
        (0, ErrorCode::Protocol)
    );
    assert!(matches!(peer.assert_closed(), Outcome::Protocol(_)));

    let mut peer = connect();
    peer.request(1, &Request::AgentInfo);
    assert_eq!(Peer::error(&peer.next()).code, ErrorCode::Protocol);
    assert!(matches!(peer.assert_closed(), Outcome::Protocol(_)));

    let mut peer = Peer::welcomed();
    peer.hello(1, 1);
    assert!(matches!(peer.assert_closed(), Outcome::Protocol(_)));
}
