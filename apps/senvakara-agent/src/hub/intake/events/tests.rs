//! MON-IMPL-46 over real loopback sockets: the five envelopes recorded in
//! MON-SPIKE-06 replayed with their recorded headers (gzip for PHP and
//! Java, chunked for the Node server, no content type there) are accepted
//! and stored; every refusal stores nothing.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

use flate2::write::GzEncoder;
use flate2::Compression;
use senvakara_monitor_core::envelope::{decide, Head, ProjectKey, RateLimiter};
use serde_json::Value;

use super::limits;
use crate::hub::intake::serve;
use crate::hub::intake::tests::{exchange, status_of, TIMING};
use crate::hub::testing::{hub, TestHub, T0_MS};

const KEYS: [&str; 4] = [
    "0123456789abcdef0123456789abcdef",
    "00112233445566778899aabbccddeeff",
    "fedcba9876543210fedcba9876543210",
    "aabbccddeeff00112233445566778899",
];
const FIXTURES: [&str; 5] = [
    "go",
    "jvm-java-core",
    "laravel",
    "nextjs-browser",
    "nextjs-server",
];

/// A hub with project 1 holding the fixtures' keys, listening.
fn listening() -> (TestHub, SocketAddr) {
    let test = hub();
    {
        let mut store = test.hub.store.lock().unwrap();
        store.create_project("Fixtures", KEYS[0], T0_MS).unwrap();
        for key in &KEYS[1..] {
            store.add_key(1, key, T0_MS).unwrap();
        }
    }
    test.hub.keys_generation.fetch_add(1, Ordering::SeqCst);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = serve(test.hub.clone(), listener, TIMING).unwrap();
    (test, address)
}

/// One recorded request: method, target, headers and the body as sent.
struct Recorded {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn recorded(name: &str) -> Recorded {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/test-fixtures/sentry-envelopes");
    let request: Value =
        serde_json::from_slice(&std::fs::read(dir.join(format!("{name}.request.json"))).unwrap())
            .unwrap();
    // LF in the repository; a Windows checkout may hold CRLF.
    let raw = std::fs::read(dir.join(format!("{name}.envelope"))).unwrap();
    let envelope = String::from_utf8(raw).unwrap().replace("\r\n", "\n");
    let headers: Vec<(String, String)> = request["headers"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(name, _)| name.as_str() != "content-length")
        .map(|(name, value)| (name.clone(), value.as_str().unwrap().to_owned()))
        .collect();
    let gzip = headers
        .iter()
        .any(|(name, value)| name == "content-encoding" && value == "gzip");
    let body = if gzip {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(envelope.as_bytes()).unwrap();
        encoder.finish().unwrap()
    } else {
        envelope.into_bytes()
    };
    Recorded {
        method: request["method"].as_str().unwrap().to_owned(),
        target: request["target"].as_str().unwrap().to_owned(),
        headers,
        body,
    }
}

impl Recorded {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(found, _)| found == name)
            .map(|(_, value)| value.as_str())
    }

    fn chunked(&self) -> bool {
        self.header("transfer-encoding") == Some("chunked")
    }

    /// The bytes on the wire: the recorded head, then the body framed as
    /// recorded (chunks of 4 KiB when chunked).
    fn wire(&self) -> Vec<u8> {
        let mut head = format!("{} {} HTTP/1.1\r\n", self.method, self.target);
        for (name, value) in &self.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        if !self.chunked() {
            head.push_str(&format!("content-length: {}\r\n", self.body.len()));
        }
        head.push_str("\r\n");
        let mut wire = head.into_bytes();
        if self.chunked() {
            for chunk in self.body.chunks(4096) {
                wire.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                wire.extend_from_slice(chunk);
                wire.extend_from_slice(b"\r\n");
            }
            wire.extend_from_slice(b"0\r\n\r\n");
        } else {
            wire.extend_from_slice(&self.body);
        }
        wire
    }

    /// The answer `envelope::decide` gives the same request.
    fn expected_body(&self) -> String {
        let keys: Vec<ProjectKey> = KEYS
            .iter()
            .map(|key| ProjectKey {
                project_id: "1".to_owned(),
                public_key: (*key).to_owned(),
            })
            .collect();
        let head = Head {
            method: &self.method,
            target: &self.target,
            client: IpAddr::from([127, 0, 0, 1]),
            x_sentry_auth: self.header("x-sentry-auth"),
            content_encoding: self.header("content-encoding"),
            content_length: (!self.chunked()).then_some(self.body.len() as u64),
        };
        let mut limiter = RateLimiter::new();
        decide(&head, &self.body, &keys, &limits(), &mut limiter, 0)
            .answer()
            .body
            .clone()
    }
}

fn stored_events(test: &TestHub) -> i64 {
    test.hub.store.lock().unwrap().event_count().unwrap()
}

#[test]
fn every_recorded_envelope_is_accepted_and_stored() {
    let (test, address) = listening();
    for name in FIXTURES {
        let request = recorded(name);
        let answer = exchange(address, &request.wire());
        assert_eq!(status_of(&answer), 200, "{name}: {answer}");
        let expected = request.expected_body();
        assert!(
            answer.ends_with(&format!("\r\n\r\n{expected}")),
            "{name}: {answer}"
        );
    }
    assert_eq!(stored_events(&test), 5);
    assert_eq!(test.events.kinds().len(), 5, "five new issues");
}

#[test]
fn an_envelope_after_100_continue_is_accepted_and_a_refusal_comes_before_it() {
    let (test, address) = listening();
    let request = recorded("go");
    let wire = request.wire();
    let split = wire.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let (head, body) = wire.split_at(split);
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(head).unwrap();
    stream.write_all(b"\r\nexpect: 100-continue").unwrap();
    stream.write_all(&body[..4]).unwrap();
    let mut first = [0u8; 25];
    stream.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"HTTP/1.1 100 Continue\r\n\r\n");
    stream.write_all(&body[4..]).unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    assert_eq!(status_of(&answer), 200, "{answer}");
    assert_eq!(stored_events(&test), 1);
    let refused = b"POST /api/1/envelope/?sentry_key=ffffffffffffffffffffffffffffffff HTTP/1.1\r\n\
                    expect: 100-continue\r\ncontent-length: 10\r\n\r\n";
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(refused).unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    assert_eq!(status_of(&answer), 403, "no 100 Continue first: {answer}");
}

#[test]
fn every_refusal_stores_nothing() {
    let (test, address) = listening();
    let go = recorded("go");
    let key = KEYS[0];
    let post = |target: &str, headers: &str, body: &[u8]| {
        let mut wire = format!(
            "POST {target} HTTP/1.1\r\nx-sentry-auth: Sentry sentry_key={key}\r\n{headers}\
             content-length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        wire.extend_from_slice(body);
        status_of(&exchange(address, &wire))
    };
    let over = vec![b'x'; 600 * 1024];
    let mut chunked =
        b"POST /api/1/envelope/ HTTP/1.1\r\ntransfer-encoding: chunked\r\n\r\n".to_vec();
    chunked.extend_from_slice(format!("{:x}\r\n", over.len()).as_bytes());
    chunked.extend_from_slice(&over);
    chunked.extend_from_slice(b"\r\n0\r\n\r\n");
    let found = [
        (
            "unknown key",
            status_of(&exchange(address, &unknown_key(&go))),
        ),
        ("other project", post("/api/2/envelope/", "", &go.body)),
        ("other path", post("/api/1/store/", "", &go.body)),
        (
            "bad gzip",
            post(
                "/api/1/envelope/",
                "content-encoding: gzip\r\n",
                b"not gzip",
            ),
        ),
        (
            "brotli",
            post("/api/1/envelope/", "content-encoding: br\r\n", &go.body),
        ),
        (
            "not an envelope",
            post("/api/1/envelope/", "", b"{\"event_id\":1}\nnope"),
        ),
        ("too long", post("/api/1/envelope/", "", &over)),
        ("too long chunked", status_of(&exchange(address, &chunked))),
        (
            "get",
            status_of(&exchange(address, b"GET /api/1/envelope/ HTTP/1.1\r\n\r\n")),
        ),
    ];
    let statuses: Vec<(&str, u16)> = found.to_vec();
    assert_eq!(
        statuses,
        [
            ("unknown key", 403),
            ("other project", 403),
            ("other path", 404),
            ("bad gzip", 400),
            ("brotli", 400),
            ("not an envelope", 400),
            ("too long", 413),
            ("too long chunked", 413),
            ("get", 405),
        ]
    );
    assert_eq!(stored_events(&test), 0);
    assert!(test.events.kinds().is_empty());
}

fn unknown_key(go: &Recorded) -> Vec<u8> {
    let mut wire = format!(
        "POST /api/1/envelope/ HTTP/1.1\r\nx-sentry-auth: Sentry sentry_key={}\r\n\
         content-length: {}\r\n\r\n",
        "f".repeat(32),
        go.body.len()
    )
    .into_bytes();
    wire.extend_from_slice(&go.body);
    wire
}

#[test]
fn a_flood_from_one_address_is_refused_with_retry_after_and_stores_nothing() {
    let (test, address) = listening();
    let go = recorded("go");
    let mut last = String::new();
    for _ in 0..40 {
        last = exchange(address, &unknown_key(&go));
    }
    assert_eq!(status_of(&last), 429, "{last}");
    assert!(last.contains("Retry-After: "), "{last}");
    assert_eq!(stored_events(&test), 0);
}
