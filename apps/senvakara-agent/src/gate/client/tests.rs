use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

use super::*;
use crate::gate::{decide, Decision};

impl GateStream for TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }

    fn closer(&self) -> io::Result<Box<dyn FnMut() + Send>> {
        let clone = self.try_clone()?;
        Ok(Box::new(move || {
            let _ = clone.shutdown(std::net::Shutdown::Both);
        }))
    }
}

/// One scripted answer of the fake gate.
pub(crate) struct Script {
    pub bytes: Vec<u8>,
    /// Keeps the connection open after the bytes until the client ends it,
    /// as Docker does with a stream.
    pub hold: bool,
}

impl Script {
    pub fn once(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into(),
            hold: false,
        }
    }

    pub fn held(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into(),
            hold: true,
        }
    }
}

/// A gate on a loopback TCP port that answers each connection with the
/// next script, after checking the request against the real allow-list:
/// a request the gate would refuse fails the test.
pub(crate) struct FakeGate {
    address: SocketAddr,
}

impl GateConnect for FakeGate {
    fn connect(&self) -> io::Result<Box<dyn GateStream>> {
        Ok(Box::new(TcpStream::connect(self.address)?))
    }
}

/// A gate that is not installed.
pub(crate) struct NoGate;

impl GateConnect for NoGate {
    fn connect(&self) -> io::Result<Box<dyn GateStream>> {
        Err(io::ErrorKind::NotFound.into())
    }
}

/// Serves `scripts` in order; the targets asked for come out of the
/// receiver. After the last script the port is closed (the gate is gone).
pub(crate) fn fake_gate(scripts: Vec<Script>) -> (Arc<FakeGate>, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, targets) = mpsc::channel();
    std::thread::spawn(move || {
        for script in scripts {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && head.len() < 8192 {
                match stream.read(&mut byte) {
                    Ok(1) => head.push(byte[0]),
                    _ => break,
                }
            }
            let parsed = crate::gate::parse_head(&head).expect("a request head the gate reads");
            match decide(&parsed.method, &parsed.target) {
                Decision::Allowed(_) => {}
                Decision::Refused(why) => panic!("the gate would refuse {}: {why}", parsed.target),
            }
            let _ = sender.send(parsed.target);
            let _ = stream.write_all(&script.bytes);
            if script.hold {
                let mut sink = [0u8; 64];
                while matches!(stream.read(&mut sink), Ok(n) if n > 0) {}
            }
        }
    });
    (Arc::new(FakeGate { address }), targets)
}

/// A chunked 200 answer carrying `body` in one chunk.
pub(crate) fn chunked(content_type: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\n\r\n"
    )
    .into_bytes();
    if !body.is_empty() {
        out.extend_from_slice(format!("{:x}\r\n", body.len()).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// The end of a chunked body.
pub(crate) const LAST_CHUNK: &[u8] = b"0\r\n\r\n";

/// Docker's frame of `payload` on `stream` (1 stdout, 2 stderr).
pub(crate) fn frame(stream: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![stream, 0, 0, 0];
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn json_answer(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn read_all(answer: Answer) -> Result<Vec<u8>, String> {
    let (mut body, mut closer) = answer.into_log_text();
    let mut out = Vec::new();
    let result = body.read_to_end(&mut out);
    closer();
    result.map(|_| out).map_err(|error| error.to_string())
}

#[test]
fn chunked_multiplexed_logs_come_out_as_plain_lines() {
    let mut frames = frame(1, b"2026-12-11T10:00:00.000000001Z hello\n");
    frames.extend(frame(2, b"2026-12-11T10:00:01Z oops\n"));
    let mut bytes = chunked(MULTIPLEXED, &frames);
    bytes.extend_from_slice(LAST_CHUNK);
    let (gate, targets) = fake_gate(vec![Script::once(bytes)]);
    let since = Timestamp::from_unix_nanos(1_765_447_200_000_000_001);
    let target = logs_target("app-web-1", Some(since), None, true);
    let answer = get(gate.as_ref(), &target, None).unwrap();
    assert_eq!(
        read_all(answer).unwrap(),
        b"2026-12-11T10:00:00.000000001Z hello\n2026-12-11T10:00:01Z oops\n"
    );
    assert_eq!(
        targets.recv().unwrap(),
        "/containers/app-web-1/logs?stdout=1&stderr=1&timestamps=1&follow=1\
         &since=1765447200.000000001"
    );
}

#[test]
fn a_tty_stream_without_frame_headers_is_passed_through() {
    let mut bytes = chunked(
        "application/vnd.docker.raw-stream",
        b"2026-12-11T10:00:00Z tty\n",
    );
    bytes.extend_from_slice(LAST_CHUNK);
    let (gate, _targets) = fake_gate(vec![Script::once(bytes)]);
    let answer = get(gate.as_ref(), &logs_target("tty", None, None, false), None).unwrap();
    assert_eq!(read_all(answer).unwrap(), b"2026-12-11T10:00:00Z tty\n");
}

#[test]
fn every_target_the_client_builds_is_on_the_gates_list() {
    let at = Timestamp::from_unix_nanos(1_765_447_200_500_000_000);
    let targets = [
        LIST_TARGET.to_string(),
        logs_target("4f1c2b3a9d8e", None, None, true),
        logs_target("web", Some(at), Some(at), false),
        events_target(None),
        events_target(Some(at)),
    ];
    for target in targets {
        assert!(
            matches!(decide("GET", &target), Decision::Allowed(_)),
            "{target}"
        );
    }
    assert_eq!(unix_time(Timestamp::from_unix_nanos(-1)), "0.000000000");
}

#[test]
fn a_missing_container_and_a_refusal_keep_their_reason() {
    let (gate, _targets) = fake_gate(vec![
        Script::once(json_answer(
            "404 Not Found",
            r#"{"message":"No such container: gone"}"#,
        )),
        Script::once(
            "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: 9\r\n\r\nnot here\n",
        ),
        Script::once(json_answer("500 Internal Server Error", "{}")),
    ]);
    let target = logs_target("gone", None, None, false);
    assert_eq!(
        get(gate.as_ref(), &target, None).err(),
        Some(GateError::NoSuchContainer("No such container: gone".into()))
    );
    assert_eq!(
        get(gate.as_ref(), &target, None).err(),
        Some(GateError::Refused("not here".into()))
    );
    assert!(matches!(
        get(gate.as_ref(), &target, None).err(),
        Some(GateError::Status { status: 500, .. })
    ));
    // The gate's port is closed after the last script.
    assert!(matches!(
        get(gate.as_ref(), &target, None).err(),
        Some(GateError::Absent | GateError::Io(_))
    ));
    assert_eq!(get(&NoGate, &target, None).err(), Some(GateError::Absent));
}

#[test]
fn a_head_over_the_cap_or_a_frame_over_a_mebibyte_is_refused() {
    let long = format!(
        "HTTP/1.1 200 OK\r\nX-Pad: {}\r\n\r\n",
        "a".repeat(MAX_HEAD + 10)
    );
    let mut huge = chunked(MULTIPLEXED, &[1, 0, 0, 0, 0x00, 0x20, 0x00, 0x00]);
    huge.extend_from_slice(LAST_CHUNK);
    let (gate, _targets) = fake_gate(vec![Script::once(long), Script::once(huge)]);
    let target = logs_target("web", None, None, false);
    let first = get(gate.as_ref(), &target, None).err();
    assert!(matches!(first, Some(GateError::Io(_))), "{first:?}");
    let answer = get(gate.as_ref(), &target, None).unwrap();
    assert!(read_all(answer).unwrap_err().contains("1 MiB"));
}

#[test]
fn a_one_shot_body_is_read_up_to_its_cap() {
    let body = r#"[{"Id":"abc"}]"#;
    let (gate, _targets) = fake_gate(vec![
        Script::once(json_answer("200 OK", body)),
        Script::once(json_answer("200 OK", body)),
    ]);
    let answer = get(gate.as_ref(), LIST_TARGET, Some(HEAD_DEADLINE)).unwrap();
    assert_eq!(read_body(answer, 1024).unwrap(), body.as_bytes());
    let answer = get(gate.as_ref(), LIST_TARGET, Some(HEAD_DEADLINE)).unwrap();
    assert!(read_body(answer, 4).is_err());
}

#[test]
fn a_held_stream_ends_when_the_closer_shuts_it() {
    let bytes = chunked(MULTIPLEXED, &frame(1, b"2026-12-11T10:00:00Z one\n"));
    let (gate, _targets) = fake_gate(vec![Script::held(bytes)]);
    let answer = get(gate.as_ref(), &logs_target("web", None, None, true), None).unwrap();
    let (mut body, mut closer) = answer.into_log_text();
    let mut first = [0u8; 25];
    body.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"2026-12-11T10:00:00Z one\n");
    let reader = std::thread::spawn(move || {
        let mut rest = Vec::new();
        body.read_to_end(&mut rest)
    });
    std::thread::sleep(Duration::from_millis(100));
    closer();
    // The blocked read returns: at the end, or with an error.
    let _ = reader.join().unwrap();
}
