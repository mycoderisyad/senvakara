//! The intake listener over real loopback sockets: heartbeats
//! (MON-IMPL-44) and the HTTP hardening shared with error intake.

mod hostile;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use senvakara_monitor_core::protocol::{ChecksList, ChecksPut, HubRequest, StatusList};
use senvakara_monitor_core::uptime::Status;
use serde_json::json;

use super::http::read_head;
use super::{client_address, serve, Timing};
use crate::hub::answer::tests::reply;
use crate::hub::checks::Net;
use crate::hub::testing::{auth, hub_with, TestHub};
use crate::hub::uptime::{INCIDENT_CLOSED, INCIDENT_OPENED};
use crate::hub::{HubConfig, MsClock};

const TOKEN: &str = "nightly-backup-0123456789abcdef0123";
pub(crate) const TIMING: Timing = Timing {
    io: Duration::from_millis(300),
    head: Duration::from_millis(400),
    deadline: Duration::from_millis(800),
};

struct Listening {
    test: TestHub,
    address: SocketAddr,
}

fn listening_with(config: HubConfig) -> Listening {
    let test = hub_with(Net::public(), config);
    let checks = json!([{"id": "backup", "name": "Nightly backup", "target": {
        "type": "heartbeat", "token": TOKEN, "period_secs": 3600, "grace_secs": 600
    }}]);
    let put = HubRequest::ChecksPut(ChecksPut {
        auth: auth(),
        version: 1,
        checks: serde_json::from_value(checks).unwrap(),
    });
    let _: ChecksList = reply(&test.hub, put);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = serve(test.hub.clone(), listener, TIMING).unwrap();
    Listening { test, address }
}

fn listening() -> Listening {
    listening_with(HubConfig::default())
}

/// Sends `request` and reads the whole answer up to the close.
pub(crate) fn exchange(address: SocketAddr, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(request).unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    String::from_utf8_lossy(&answer).into_owned()
}

fn get(address: SocketAddr, path: &str) -> String {
    exchange(
        address,
        format!("GET {path} HTTP/1.1\r\nHost: hub\r\n\r\n").as_bytes(),
    )
}

pub(crate) fn status_of(answer: &str) -> u16 {
    answer
        .get(9..12)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0)
}

fn backup_status(test: &TestHub) -> Status {
    let list: StatusList = reply(&test.hub, HubRequest::Status);
    list.checks[0].status
}

#[test]
fn a_ping_with_the_token_answers_ok_and_any_other_path_answers_an_empty_404() {
    let on = listening();
    let answer = get(on.address, &format!("/hb/{TOKEN}"));
    assert_eq!(status_of(&answer), 200, "{answer}");
    assert!(answer.contains("Connection: close\r\n"));
    assert!(answer.ends_with("\r\n\r\nOK\n"));
    for path in [
        "/hb/nightly-backup-0123456789abcdef0124".to_owned(),
        "/hb/short".to_owned(),
        format!("/hb/{TOKEN}x"),
        "/".to_owned(),
        "/hb/".to_owned(),
        "/metrics".to_owned(),
    ] {
        let answer = get(on.address, &path);
        assert_eq!(status_of(&answer), 404, "{path}");
        assert!(
            answer.ends_with("Content-Length: 0\r\nConnection: close\r\n\r\n"),
            "{answer}"
        );
        assert!(
            !answer.contains("backup") && !answer.contains("hb"),
            "no detail: {answer}"
        );
    }
}

#[test]
fn silence_past_period_and_grace_opens_an_incident_and_a_ping_closes_it() {
    let on = listening();
    let test = &on.test;
    test.hub.judge_heartbeats(test.clock.now_ms());
    assert_eq!(backup_status(test), Status::Up);
    test.clock.advance(4_201_000);
    test.hub.judge_heartbeats(test.clock.now_ms());
    assert_eq!(backup_status(test), Status::Down);
    assert_eq!(test.events.kinds(), [INCIDENT_OPENED]);
    let answer = exchange(
        on.address,
        format!("POST /hb/{TOKEN} HTTP/1.1\r\nContent-Length: 4\r\n\r\ndone").as_bytes(),
    );
    assert_eq!(status_of(&answer), 200, "{answer}");
    assert_eq!(backup_status(test), Status::Up);
    assert_eq!(test.events.kinds(), [INCIDENT_OPENED, INCIDENT_CLOSED]);
}

#[test]
fn a_client_that_expects_100_continue_gets_it_before_sending_the_body() {
    let on = listening();
    let mut stream = TcpStream::connect(on.address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let head =
        format!("POST /hb/{TOKEN} HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    let mut first = [0u8; 25];
    stream.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"HTTP/1.1 100 Continue\r\n\r\n");
    stream.write_all(b"ok").unwrap();
    let mut rest = String::new();
    let _ = stream.read_to_string(&mut rest);
    assert_eq!(status_of(&rest), 200, "{rest}");
    let other = exchange(on.address, b"GET /hb/x HTTP/1.1\r\nExpect: later\r\n\r\n");
    assert_eq!(status_of(&other), 417);
}

#[test]
fn pings_are_rate_limited_per_address_unknown_tokens_included() {
    let on = listening();
    let statuses: Vec<u16> = (0..70)
        .map(|n| status_of(&get(on.address, &format!("/hb/guess-{n:0>40}"))))
        .collect();
    assert!(statuses.iter().take(60).all(|status| *status == 404));
    assert_eq!(statuses.last(), Some(&429));
    let limited = get(on.address, &format!("/hb/{TOKEN}"));
    assert!(limited.contains("Retry-After: "), "{limited}");
}

#[test]
fn oversized_and_malformed_heads_are_refused_with_their_status() {
    let on = listening();
    let long = format!("GET /hb/{} HTTP/1.1\r\n\r\n", "a".repeat(9_000));
    assert_eq!(status_of(&exchange(on.address, long.as_bytes())), 414);
    let many = format!("GET / HTTP/1.1\r\n{}\r\n", "A: b\r\n".repeat(65));
    assert_eq!(status_of(&exchange(on.address, many.as_bytes())), 431);
    let smuggled =
        b"POST /hb/x HTTP/1.1\r\nContent-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\n";
    assert_eq!(status_of(&exchange(on.address, smuggled)), 400);
    let folded = b"GET /hb/x HTTP/1.1\r\nA: b\r\n c\r\n\r\n";
    assert_eq!(status_of(&exchange(on.address, folded)), 400);
    let big = format!("POST /hb/{TOKEN} HTTP/1.1\r\nContent-Length: 20000\r\n\r\n");
    let mut stream = TcpStream::connect(on.address).unwrap();
    stream.write_all(big.as_bytes()).unwrap();
    stream.write_all(&[b'x'; 20_000]).unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    assert_eq!(status_of(&answer), 413);
}

#[test]
fn a_slow_client_is_cut_off_at_the_deadline() {
    let on = listening();
    let mut stream = TcpStream::connect(on.address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let started = Instant::now();
    for byte in b"GET /hb/abc" {
        let _ = stream.write_all(&[*byte]);
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(answer.is_empty() || status_of(&answer) == 408, "{answer}");
}

#[test]
fn beyond_the_workers_and_the_queue_a_connection_gets_503() {
    // One worker and no queue: the first connection holds the worker
    // until its deadline.
    let on = listening_with(HubConfig {
        intake_workers: 1,
        intake_queue: 0,
        ..HubConfig::default()
    });
    // A first request proves the worker is up and waiting. With no queue
    // a connection that comes before the worker waits in `recv` gets 503,
    // which a loaded machine shows: ask again until the worker answers.
    let until = Instant::now() + Duration::from_secs(5);
    while status_of(&get(on.address, "/")) != 404 {
        assert!(Instant::now() < until, "the worker never answered");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(50));
    let mut holder = TcpStream::connect(on.address).unwrap();
    holder.write_all(b"GET /hb/").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let answer = get(on.address, &format!("/hb/{TOKEN}"));
    assert_eq!(status_of(&answer), 503, "{answer}");
    assert!(answer.contains("Retry-After: 5\r\n"));
}

fn head(text: &str) -> super::http::Request {
    read_head(&mut std::io::Cursor::new(text.as_bytes().to_vec())).unwrap()
}

fn ip(text: &str) -> std::net::IpAddr {
    text.parse().unwrap()
}

fn trusting(proxies: &[&str]) -> HubConfig {
    HubConfig {
        trust_forwarded_for: true,
        trusted_proxies: proxies.iter().map(|p| ip(p)).collect(),
        ..HubConfig::default()
    }
}

#[test]
fn forwarded_for_counts_only_from_a_trusted_proxy_and_only_its_right_most_entry() {
    let request = head("GET / HTTP/1.1\r\nX-Forwarded-For: 6.6.6.6, 203.0.113.9\r\n\r\n");
    let (proxy, direct, client) = (ip("127.0.0.1"), ip("198.51.100.4"), ip("203.0.113.9"));
    let on = trusting(&["127.0.0.1", "::1"]);
    assert_eq!(client_address(proxy, &request, &on), client);
    assert_eq!(
        client_address(proxy, &request, &HubConfig::default()),
        proxy,
        "off by default"
    );
    assert_eq!(client_address(direct, &request, &on), direct);
    assert_eq!(
        client_address(ip("127.0.0.2"), &request, &on),
        ip("127.0.0.2"),
        "a loopback peer that is not named is not a proxy"
    );
    let forged = head("GET / HTTP/1.1\r\nX-Forwarded-For: not an address\r\n\r\n");
    assert_eq!(client_address(proxy, &forged, &on), proxy);
}

#[test]
fn a_forwarded_entry_with_a_port_or_brackets_names_its_address() {
    let on = trusting(&["127.0.0.1"]);
    for (entry, client) in [
        ("203.0.113.9:4711", "203.0.113.9"),
        ("[2001:db8::7]:443", "2001:db8::7"),
        ("[2001:db8::7]", "2001:db8::7"),
    ] {
        let request = head(&format!(
            "GET / HTTP/1.1\r\nX-Forwarded-For: {entry}\r\n\r\n"
        ));
        assert_eq!(
            client_address(ip("127.0.0.1"), &request, &on),
            ip(client),
            "{entry}"
        );
    }
    let forged = head("GET / HTTP/1.1\r\nX-Forwarded-For: [203.0.113.9]\r\n\r\n");
    assert_eq!(
        client_address(ip("127.0.0.1"), &forged, &on),
        ip("127.0.0.1"),
        "brackets hold only IPv6"
    );
}

#[test]
fn a_chain_of_trusted_proxies_is_walked_back_to_the_first_untrusted_entry() {
    // A tunnel connector on this host behind a front proxy at 10.0.0.9:
    // the client is left of the front proxy's entry, a forged entry left
    // of the client is never read.
    let on = trusting(&["127.0.0.1", "10.0.0.9"]);
    let chain = head(
        "GET / HTTP/1.1\r\nX-Forwarded-For: 6.6.6.6\r\n\
         X-Forwarded-For: 203.0.113.9, 10.0.0.9\r\n\r\n",
    );
    assert_eq!(
        client_address(ip("127.0.0.1"), &chain, &on),
        ip("203.0.113.9")
    );
    let only_proxies = head("GET / HTTP/1.1\r\nX-Forwarded-For: 10.0.0.9\r\n\r\n");
    assert_eq!(
        client_address(ip("127.0.0.1"), &only_proxies, &on),
        ip("10.0.0.9")
    );
    let mapped = head("GET / HTTP/1.1\r\nX-Forwarded-For: ::ffff:203.0.113.9\r\n\r\n");
    assert_eq!(
        client_address(ip("::ffff:127.0.0.1"), &mapped, &on),
        ip("203.0.113.9"),
        "mapped addresses count as IPv4"
    );
}

#[test]
fn off_loopback_only_the_trusted_proxy_may_connect() {
    // The listener is on loopback in the test, so the peer filter is
    // checked on the configuration it uses.
    let config = HubConfig {
        intake_bind: ip("10.0.0.5"),
        trusted_proxies: vec![ip("10.0.0.9")],
        ..HubConfig::default()
    };
    assert!(config.accepts_peer(ip("10.0.0.9")));
    assert!(!config.accepts_peer(ip("203.0.113.9")));
    let on = listening();
    assert_eq!(
        status_of(&get(on.address, "/")),
        404,
        "loopback still answers"
    );
}
