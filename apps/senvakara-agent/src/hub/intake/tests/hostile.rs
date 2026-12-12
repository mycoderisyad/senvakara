//! MON-IMPL-52 against the real listener with the test time-outs (300 ms
//! per read, 400 ms per head, 800 ms per request): many silent
//! connections, slow heads and bodies, lying or broken `Content-Length`,
//! compressed bombs, one forwarded client holding workers. Each test
//! bounds its time, checks that the listener answers again afterwards and
//! prints one `hostile intake ...` record.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression;

use super::{exchange, get, listening, listening_with, status_of, trusting, TIMING, TOKEN};
use crate::hub::intake::serve;
use crate::hub::testing::{hub, TestHub, T0_MS};
use crate::hub::HubConfig;

const KEY: &str = "0123456789abcdef0123456789abcdef";

/// Reads one answer head, then hangs up so the server's gentle close ends
/// at once; `None` when the server closed without answering.
fn head_of(stream: &mut TcpStream) -> Option<u16> {
    let mut seen = Vec::new();
    let mut byte = [0u8; 1];
    while !seen.ends_with(b"\r\n\r\n") && seen.len() < 4096 {
        match stream.read(&mut byte) {
            Ok(1) => seen.push(byte[0]),
            _ => break,
        }
    }
    (!seen.is_empty()).then(|| status_of(&String::from_utf8_lossy(&seen)))
}

/// The listener answers a plain request again, within `within`.
fn answers_again(address: SocketAddr, within: Duration) {
    let until = Instant::now() + within;
    while status_of(&get(address, "/")) != 404 {
        assert!(Instant::now() < until, "the listener did not recover");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn many_silent_connections_are_answered_or_closed_and_the_listener_recovers() {
    // Two workers, a queue of two: of 40 silent connections two are read
    // until their time-out, two wait, the busy refuser answers the others.
    let on = listening_with(HubConfig {
        intake_workers: 2,
        intake_queue: 2,
        ..HubConfig::default()
    });
    let started = Instant::now();
    let threads: Vec<_> = (0..40)
        .map(|_| {
            let address = on.address;
            thread::spawn(move || {
                let mut stream = TcpStream::connect(address).ok()?;
                stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
                head_of(&mut stream)
            })
        })
        .collect();
    let statuses: Vec<Option<u16>> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let elapsed = started.elapsed();
    let busy = statuses.iter().filter(|s| **s == Some(503)).count();
    let timed_out = statuses.iter().filter(|s| **s == Some(408)).count();
    let closed = statuses.iter().filter(|s| s.is_none()).count();
    eprintln!(
        "hostile intake/silent connections: 40 connections, {busy} busy, {timed_out} timed \
         out, {closed} closed unanswered, all ended in {} ms",
        elapsed.as_millis()
    );
    assert!(
        statuses
            .iter()
            .all(|s| matches!(s, None | Some(408) | Some(503))),
        "{statuses:?}"
    );
    assert!(busy >= 30, "{statuses:?}");
    assert!(elapsed < Duration::from_secs(4), "{elapsed:?}");
    answers_again(on.address, Duration::from_secs(3));
}

#[test]
fn slow_heads_and_slow_bodies_are_cut_at_the_request_deadline() {
    let on = listening();
    let started = Instant::now();
    // The head of the second is sent at once, so its body is what drips.
    let drips: Vec<(&str, Vec<u8>, Vec<u8>)> = vec![
        (
            "head",
            Vec::new(),
            format!("GET /hb/{TOKEN} HTTP/1.1\r\nHost: hub\r\n").into_bytes(),
        ),
        (
            "body",
            format!("POST /hb/{TOKEN} HTTP/1.1\r\nContent-Length: 200\r\n\r\n").into_bytes(),
            "x".repeat(200).into_bytes(),
        ),
    ];
    let threads: Vec<_> = drips
        .into_iter()
        .map(|(what, head, bytes)| {
            let address = on.address;
            thread::spawn(move || {
                let mut stream = TcpStream::connect(address).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_millis(20)))
                    .unwrap();
                stream.write_all(&head).unwrap();
                // One byte every 50 ms: each read is in time, the whole
                // request is not.
                let mut answer = Vec::new();
                for byte in bytes {
                    if stream.write_all(&[byte]).is_err() {
                        break;
                    }
                    let mut buf = [0u8; 512];
                    match stream.read(&mut buf) {
                        Ok(0) => break,
                        Ok(read) => {
                            answer.extend_from_slice(&buf[..read]);
                            break;
                        }
                        Err(_) => thread::sleep(Duration::from_millis(30)),
                    }
                }
                (
                    what,
                    String::from_utf8_lossy(&answer).into_owned(),
                    Instant::now(),
                )
            })
        })
        .collect();
    for thread in threads {
        let (what, answer, ended) = thread.join().unwrap();
        let took = ended - started;
        eprintln!(
            "hostile intake/slow {what}: one byte per 50 ms, cut after {} ms with {:?}",
            took.as_millis(),
            answer.get(..12).unwrap_or(&answer)
        );
        assert!(took < Duration::from_secs(3), "{what}: {took:?}");
        assert!(
            answer.is_empty() || status_of(&answer) == 408,
            "{what}: {answer}"
        );
    }
    answers_again(on.address, Duration::from_secs(3));
}

/// When the server answered or closed `stream`, fed one byte of `bytes`
/// every 50 ms, and the start of its answer.
fn drip_until_cut(stream: &mut TcpStream, bytes: &[u8]) -> (Instant, String) {
    stream
        .set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    let mut answer = Vec::new();
    for byte in bytes {
        if stream.write_all(&[*byte]).is_err() {
            break;
        }
        let mut buf = [0u8; 512];
        match stream.read(&mut buf) {
            Ok(read) => {
                answer.extend_from_slice(&buf[..read]);
                break;
            }
            Err(_) => thread::sleep(Duration::from_millis(30)),
        }
    }
    (
        Instant::now(),
        String::from_utf8_lossy(&answer).into_owned(),
    )
}

#[test]
fn a_slow_head_is_cut_at_the_head_deadline_before_the_request_deadline() {
    let on = listening();
    let started = Instant::now();
    let mut stream = TcpStream::connect(on.address).unwrap();
    let head = format!(
        "GET /hb/{TOKEN} HTTP/1.1\r\nHost: hub\r\nX-Pad: {}\r\n",
        "p".repeat(40)
    );
    let (cut, answer) = drip_until_cut(&mut stream, head.as_bytes());
    let took = cut - started;
    assert!(answer.is_empty() || status_of(&answer) == 408, "{answer}");
    eprintln!(
        "hostile intake/slow head: one byte per 50 ms, cut after {} ms (head deadline {} ms)",
        took.as_millis(),
        TIMING.head.as_millis()
    );
    assert!(took >= TIMING.head, "{took:?}");
    assert!(
        took < TIMING.deadline - Duration::from_millis(100),
        "{took:?}"
    );
    answers_again(on.address, Duration::from_secs(3));
}

#[test]
fn a_ping_with_an_unknown_token_is_refused_before_its_body_is_read() {
    let on = listening();
    let started = Instant::now();
    let mut stream = TcpStream::connect(on.address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let guess = format!("/hb/guess-{:0>40}", 7);
    let head = format!("POST {guess} HTTP/1.1\r\nContent-Length: 200\r\n\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    let status = head_of(&mut stream);
    let took = started.elapsed();
    eprintln!(
        "hostile intake/unknown token with a body never sent: {status:?} after {} ms",
        took.as_millis()
    );
    assert_eq!(status, Some(404));
    assert!(took < TIMING.io - Duration::from_millis(100), "{took:?}");
}

#[test]
fn one_forwarded_client_holds_at_most_one_worker() {
    let on = listening_with(trusting(&["127.0.0.1"]));
    let from = |client: &str, rest: &str| {
        format!("POST /hb/{TOKEN} HTTP/1.1\r\nX-Forwarded-For: {client}\r\n{rest}")
    };
    // A body that never comes keeps this request in a worker.
    let mut holder = TcpStream::connect(on.address).unwrap();
    let held = from("203.0.113.9", "Content-Length: 200\r\n\r\n");
    holder.write_all(held.as_bytes()).unwrap();
    thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    let second = exchange(on.address, from("203.0.113.9", "\r\n").as_bytes());
    let took = started.elapsed();
    eprintln!(
        "hostile intake/one client, two requests: the second answered {} after {} ms",
        status_of(&second),
        took.as_millis()
    );
    assert_eq!(status_of(&second), 429, "{second}");
    assert!(second.contains("Retry-After: 1\r\n"), "{second}");
    let other = exchange(on.address, from("203.0.113.10", "\r\n").as_bytes());
    assert_eq!(status_of(&other), 200, "another client is served");
    drop(holder);
    answers_again(on.address, Duration::from_secs(3));
}

#[test]
fn broken_and_lying_content_lengths_are_refused_in_bounded_time() {
    let on = listening();
    let post = |length: &str| {
        format!("POST /hb/{TOKEN} HTTP/1.1\r\nContent-Length: {length}\r\n\r\nabc").into_bytes()
    };
    let broken = [
        "-1",
        "abc",
        "+3",
        "0x3",
        "1e3",
        "3 3",
        "",
        "99999999999999999999",
        "18446744073709551616",
    ];
    for length in broken {
        let answer = exchange(on.address, &post(length));
        assert_eq!(
            status_of(&answer),
            400,
            "Content-Length {length:?}: {answer}"
        );
    }
    let twice =
        format!("POST /hb/{TOKEN} HTTP/1.1\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\nabcd");
    assert_eq!(status_of(&exchange(on.address, twice.as_bytes())), 400);
    // A length the client never sends: the worker waits one read time-out,
    // not for the bytes, and holds at most the cap.
    for length in ["4096", "9223372036854775807"] {
        let started = Instant::now();
        let answer = exchange(on.address, &post(length));
        let took = started.elapsed();
        eprintln!(
            "hostile intake/lying Content-Length {length}: answered {} after {} ms",
            status_of(&answer),
            took.as_millis()
        );
        assert!(took < Duration::from_secs(3), "{took:?}");
        assert!(
            answer.is_empty() || matches!(status_of(&answer), 408 | 413),
            "{answer}"
        );
    }
    answers_again(on.address, Duration::from_secs(3));
}

/// A hub with project 1 and its key, listening.
fn intake_with_key() -> (TestHub, SocketAddr) {
    let test = hub();
    test.hub
        .store
        .lock()
        .unwrap()
        .create_project("Bombs", KEY, T0_MS)
        .unwrap();
    test.hub.keys_generation.fetch_add(1, Ordering::SeqCst);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = serve(test.hub.clone(), listener, TIMING).unwrap();
    (test, address)
}

fn envelope_post(encoding: &str, body: &[u8]) -> Vec<u8> {
    let mut wire = format!(
        "POST /api/1/envelope/ HTTP/1.1\r\nx-sentry-auth: Sentry sentry_key={KEY}\r\n\
         content-encoding: {encoding}\r\ncontent-length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    wire.extend_from_slice(body);
    wire
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn compressed_bombs_are_refused_quickly_and_store_nothing() {
    let (test, address) = intake_with_key();
    let zeros = vec![0u8; 16 * 1024 * 1024];
    let gzip_bomb = gzip(&zeros);
    let zlib_bomb = {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&zeros).unwrap();
        encoder.finish().unwrap()
    };
    // An envelope header and then a bomb inside the bomb.
    let mut nested_text = b"{}\n{\"type\":\"event\"}\n".to_vec();
    nested_text.extend_from_slice(&gzip_bomb);
    let nested = gzip(&nested_text);
    let members = gzip(b"").repeat(20_000);
    let cases = [
        ("gzip 16 MiB of zeros", "gzip", gzip_bomb, 413),
        ("zlib 16 MiB of zeros", "deflate", zlib_bomb, 413),
        ("gzip inside gzip", "gzip", nested, 400),
        ("20,000 empty gzip members", "gzip", members, 400),
    ];
    for (what, encoding, body, status) in cases {
        let started = Instant::now();
        let answer = exchange(address, &envelope_post(encoding, &body));
        let took = started.elapsed();
        eprintln!(
            "hostile intake/bomb {what}: {} B sent, answered {} after {} ms",
            body.len(),
            status_of(&answer),
            took.as_millis()
        );
        assert_eq!(status_of(&answer), status, "{what}: {answer}");
        assert!(took < Duration::from_secs(2), "{what}: {took:?}");
    }
    let stored = test.hub.store.lock().unwrap().event_count().unwrap();
    assert_eq!(stored, 0);
}
