//! Who may send what to the hub service, and how its answers come back
//! (ADR-057). The hub is the real [`HubService`] over in-memory pipes, or a
//! scripted one for what a real hub would not do.

use std::io::{pipe, PipeReader, PipeWriter};
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use senvakara_monitor_core::protocol::{
    from_payload, ChecksPut, NoticesQuery, ProjectCreate, ResultsRead, ResultsTier, SignalList,
    Welcome, WriteAuth,
};
use serde_json::json;

use super::*;
use crate::hub::testing::{hub, hub_with_notice_log, SECRET};
use crate::hub::HubService;
use crate::server::serve_connection;
use crate::store::StoreOptions;

/// The real hub service behind pipes; counts the connections opened.
struct PipeHub {
    service: Arc<HubService>,
    connects: AtomicUsize,
}

impl PipeHub {
    fn new(hub: Arc<crate::hub::Hub>) -> Self {
        Self {
            service: Arc::new(HubService::new(hub)),
            connects: AtomicUsize::new(0),
        }
    }

    fn connects(&self) -> usize {
        self.connects.load(Ordering::SeqCst)
    }
}

impl HubConnect for PipeHub {
    fn connect(&self) -> io::Result<HubConn> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        let (hub_reads, to_hub) = pipe()?;
        let (from_hub, hub_writes) = pipe()?;
        let service = Arc::clone(&self.service);
        thread::spawn(move || serve_connection(hub_reads, hub_writes, service));
        Ok(HubConn {
            reader: Box::new(from_hub),
            writer: Box::new(to_hub),
            closer: Box::new(|| {}),
        })
    }
}

impl HubConnect for Arc<PipeHub> {
    fn connect(&self) -> io::Result<HubConn> {
        self.as_ref().connect()
    }
}

/// A socket that cannot be opened.
struct Unreachable(io::ErrorKind);

impl HubConnect for Unreachable {
    fn connect(&self) -> io::Result<HubConn> {
        Err(io::Error::from(self.0))
    }
}

/// A hub played by `script`, which gets the agent's end of the pipes.
struct Scripted(fn(PipeReader, PipeWriter));

impl HubConnect for Scripted {
    fn connect(&self) -> io::Result<HubConn> {
        let (hub_reads, to_hub) = pipe()?;
        let (from_hub, hub_writes) = pipe()?;
        let script = self.0;
        thread::spawn(move || script(hub_reads, hub_writes));
        Ok(HubConn {
            reader: Box::new(from_hub),
            writer: Box::new(to_hub),
            closer: Box::new(|| {}),
        })
    }
}

fn secret() -> SecretHash {
    SecretHash::of_secret_hex(SECRET).unwrap()
}

fn auth(secret: &str) -> WriteAuth {
    WriteAuth {
        secret: secret.to_owned(),
    }
}

/// What the desktop would receive for `request` sent with id 77.
fn relay(link: &HubLink, request: HubRequest, cancel: &AtomicBool) -> Vec<Frame> {
    let mut frames = Vec::new();
    let mut send = |frame: &Frame| {
        frames.push(frame.clone());
        Ok(())
    };
    let last = forward(Some(link), Some(&secret()), 77, request, cancel, &mut send).unwrap();
    frames.push(last);
    frames
}

fn code_of(frame: &Frame) -> ErrorCode {
    assert_eq!(frame.kind, Kind::Error, "{frame:?}");
    ErrorReply::decode(&frame.payload).unwrap().code
}

fn read_frame(reader: &mut PipeReader, decoder: &mut Decoder) -> Option<Frame> {
    let mut buf = [0u8; 4096];
    loop {
        if let Ok(Some(frame)) = decoder.next_frame() {
            return Some(frame);
        }
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => return None,
            Ok(read) => decoder.push(&buf[..read]),
        }
    }
}

fn send_frame(writer: &mut PipeWriter, frame: &Frame) {
    let _ = writer.write_all(&frame.encode().unwrap());
}

fn welcome(writer: &mut PipeWriter) {
    let welcome = Welcome {
        version: 1,
        agent_accepts: SUPPORTED,
        agent: "senvakara-agent test".into(),
    };
    send_frame(writer, &welcome.to_frame());
}

#[test]
fn a_read_request_reaches_the_hub_and_comes_back_under_the_desktops_id() {
    let hub = Arc::new(PipeHub::new(hub().hub));
    let link = HubLink::new(Box::new(Arc::clone(&hub)));
    let frames = relay(&link, HubRequest::Signals, &AtomicBool::new(false));
    assert_eq!(frames.len(), 1);
    assert_eq!((frames[0].kind, frames[0].id), (Kind::Response, 77));
    let list: SignalList = from_payload(&frames[0].payload).unwrap();
    assert!(list.signals.is_empty());
    assert_eq!(hub.connects(), 1);
}

#[test]
fn a_write_with_the_secret_is_stored_and_a_stream_ends_under_the_desktops_id() {
    let hub = Arc::new(PipeHub::new(hub().hub));
    let link = HubLink::new(Box::new(Arc::clone(&hub)));
    let never = AtomicBool::new(false);
    let checks =
        json!([{"id": "site", "target": {"type": "tcp", "host": "db.example", "port": 5432}}]);
    let put = HubRequest::ChecksPut(ChecksPut {
        auth: auth(SECRET),
        version: 1,
        checks: serde_json::from_value(checks).unwrap(),
    });
    let frames = relay(&link, put, &never);
    assert_eq!((frames[0].kind, frames[0].id), (Kind::Response, 77));
    let read = HubRequest::ResultsRead(ResultsRead {
        check_id: "site".into(),
        from_ms: 0,
        to_ms: i64::MAX,
        tier: ResultsTier::Raw,
    });
    let frames = relay(&link, read, &never);
    let last = frames.last().unwrap();
    assert_eq!((last.kind, last.id), (Kind::End, 77));
    assert!(frames.iter().all(|frame| frame.id == 77));
}

#[test]
fn writes_without_the_secret_and_internal_methods_never_reach_the_hub() {
    let hub = Arc::new(PipeHub::new(hub().hub));
    let link = HubLink::new(Box::new(Arc::clone(&hub)));
    let never = AtomicBool::new(false);
    let create = |secret: &str| {
        HubRequest::ProjectsCreate(ProjectCreate {
            auth: auth(secret),
            name: "Shop".into(),
        })
    };
    let wrong = "ff".repeat(32);
    let frames = relay(&link, create(&wrong), &never);
    assert_eq!(code_of(&frames[0]), ErrorCode::Unauthorized);
    let mut sink = |_: &Frame| Ok(());
    let unset = forward(Some(&link), None, 5, create(SECRET), &never, &mut sink).unwrap();
    assert_eq!(
        code_of(&unset),
        ErrorCode::Unauthorized,
        "no hash, no writes"
    );
    let internal = HubRequest::NoticesSince(NoticesQuery {
        cursor: 0,
        limit: 10,
    });
    let frames = relay(&link, internal, &never);
    assert_eq!(code_of(&frames[0]), ErrorCode::UnknownMethod);
    assert_eq!(hub.connects(), 0, "refused before a connection was opened");
}

#[test]
fn without_a_hub_every_hub_method_is_unknown_as_before() {
    let never = AtomicBool::new(false);
    let mut sink = |_: &Frame| Ok(());
    let none = forward(
        None,
        Some(&secret()),
        3,
        HubRequest::Status,
        &never,
        &mut sink,
    )
    .unwrap();
    assert_eq!(code_of(&none), ErrorCode::UnknownMethod);
    for kind in [io::ErrorKind::NotFound, io::ErrorKind::ConnectionRefused] {
        let link = HubLink::new(Box::new(Unreachable(kind)));
        let frames = relay(&link, HubRequest::Status, &never);
        assert_eq!(code_of(&frames[0]), ErrorCode::UnknownMethod, "{kind:?}");
    }
    let link = HubLink::new(Box::new(Unreachable(io::ErrorKind::PermissionDenied)));
    let frames = relay(&link, HubRequest::Status, &never);
    assert_eq!(code_of(&frames[0]), ErrorCode::Internal);
}

#[test]
fn a_cancel_from_the_desktop_reaches_the_hub_and_its_end_comes_back() {
    fn script(mut reads: PipeReader, mut writes: PipeWriter) {
        let mut decoder = Decoder::new();
        let hello = read_frame(&mut reads, &mut decoder).unwrap();
        assert_eq!(hello.kind, Kind::Hello);
        welcome(&mut writes);
        let request = read_frame(&mut reads, &mut decoder).unwrap();
        assert_eq!((request.kind, request.id), (Kind::Request, HUB_ID));
        send_frame(
            &mut writes,
            &Frame::new(Kind::Chunk, HUB_ID, b"{}".to_vec()),
        );
        while let Some(frame) = read_frame(&mut reads, &mut decoder) {
            if frame.kind == Kind::Cancel && frame.id == HUB_ID {
                let end = End::new(EndStatus::Cancelled, "cancelled");
                send_frame(&mut writes, &end.to_frame(HUB_ID));
            }
        }
    }
    let link = HubLink::new(Box::new(Scripted(script)));
    let cancel = Arc::new(AtomicBool::new(false));
    let setter = Arc::clone(&cancel);
    let mut frames = Vec::new();
    let mut send = |frame: &Frame| {
        frames.push(frame.clone());
        // The desktop cancels once the first chunk has arrived.
        setter.store(true, Ordering::SeqCst);
        Ok(())
    };
    let read = HubRequest::ResultsRead(ResultsRead {
        check_id: "site".into(),
        from_ms: 0,
        to_ms: 1,
        tier: ResultsTier::Raw,
    });
    let last = forward(Some(&link), None, 9, read, &cancel, &mut send).unwrap();
    assert_eq!((frames[0].kind, frames[0].id), (Kind::Chunk, 9));
    assert_eq!((last.kind, last.id), (Kind::End, 9));
    let end = End::decode(&last.payload).unwrap();
    assert_eq!(end.status, EndStatus::Cancelled);
}

#[test]
fn a_hub_that_answers_out_of_turn_or_not_at_all_fails_the_request() {
    fn wrong_id(mut reads: PipeReader, mut writes: PipeWriter) {
        let mut decoder = Decoder::new();
        read_frame(&mut reads, &mut decoder);
        welcome(&mut writes);
        read_frame(&mut reads, &mut decoder);
        send_frame(&mut writes, &Frame::new(Kind::Response, 2, b"{}".to_vec()));
        while read_frame(&mut reads, &mut decoder).is_some() {}
    }
    fn not_a_hub(mut reads: PipeReader, mut writes: PipeWriter) {
        let mut decoder = Decoder::new();
        read_frame(&mut reads, &mut decoder);
        send_frame(&mut writes, &Frame::new(Kind::Response, 0, b"{}".to_vec()));
    }
    fn hangs_up(mut reads: PipeReader, mut writes: PipeWriter) {
        let mut decoder = Decoder::new();
        read_frame(&mut reads, &mut decoder);
        welcome(&mut writes);
        read_frame(&mut reads, &mut decoder);
    }
    let never = AtomicBool::new(false);
    for script in [wrong_id as fn(_, _), not_a_hub, hangs_up] {
        let link = HubLink::new(Box::new(Scripted(script)));
        let frames = relay(&link, HubRequest::Status, &never);
        assert_eq!(frames.len(), 1);
        assert_eq!(code_of(&frames[0]), ErrorCode::Internal);
        assert_eq!(frames[0].id, 77);
    }
}

#[test]
fn the_hubs_notices_become_agent_events_once_and_only_its_own_kinds() {
    let hub = hub_with_notice_log();
    hub.sink.append(
        1_800_000_000,
        "hub.incident.opened",
        &json!({"check_id": "a"}),
    );
    // A hub must not speak for the collector's rules.
    hub.sink
        .append(1_800_000_001, "alert.started_firing", &json!({}));
    hub.sink
        .append(1_800_000_002, "hub.issue.new", &json!({"issue_id": 4}));
    let link = HubLink::new(Box::new(PipeHub::new(Arc::clone(&hub))));
    let store = Mutex::new(Store::open_in_memory(StoreOptions::default()).unwrap());
    assert_eq!(link.pull(&store), Ok(2));
    assert_eq!(link.roles(), [Role::HubErrors]);
    let page = store.lock().unwrap().events_since(0, 500).unwrap();
    let kinds: Vec<&str> = page.events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, ["hub.incident.opened", "hub.issue.new"]);
    assert_eq!(page.events[1].body, json!({"issue_id": 4}));
    assert_eq!(page.events[0].ts, 1_800_000_000);
    assert_eq!(store.lock().unwrap().hub_cursor().unwrap(), 3);

    assert_eq!(link.pull(&store), Ok(0), "nothing twice");
    hub.sink
        .append(1_800_000_003, "hub.incident.closed", &json!({}));
    assert_eq!(link.pull(&store), Ok(1));
    let all = store.lock().unwrap().events_since(0, 500).unwrap();
    assert_eq!(all.events.len(), 3);
}

#[test]
fn without_a_hub_a_pull_stores_nothing_and_forgets_the_roles() {
    let store = Mutex::new(Store::open_in_memory(StoreOptions::default()).unwrap());
    let link = HubLink::new(Box::new(Unreachable(io::ErrorKind::NotFound)));
    *link.roles.lock().unwrap() = vec![Role::HubUptime];
    assert_eq!(link.pull(&store), Ok(0));
    assert!(link.roles().is_empty());
    let denied = HubLink::new(Box::new(Unreachable(io::ErrorKind::PermissionDenied)));
    assert!(denied.pull(&store).is_err());
}
