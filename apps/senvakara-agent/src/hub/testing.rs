//! Test helpers: a hub on an in-memory store with a manual clock, TLS
//! certificates made at run time, and stand-in servers on loopback.
//!
//! The certificates are Ed25519, self-signed, built here in DER and signed
//! with ring (already in the tree through rustls), because no crate in the
//! lock generates certificates. They exist only in memory.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use senvakara_monitor_core::protocol::{Role, SecretHash, WriteAuth};
use serde_json::Value;

use super::checks::Net;
use super::store::HubStore;
use super::{EventSink, Hub, HubConfig, ManualMsClock};

pub(crate) const SECRET: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
/// 2027-01-15T08:00:00Z.
pub(crate) const T0_MS: i64 = 1_799_913_600_000;

pub(crate) fn auth() -> WriteAuth {
    WriteAuth {
        secret: SECRET.to_owned(),
    }
}

/// Events the hub appended, in order.
#[derive(Default)]
pub(crate) struct Events(pub(crate) Mutex<Vec<(i64, String, Value)>>);

impl EventSink for Events {
    fn append(&self, ts: i64, kind: &str, body: &Value) {
        self.0
            .lock()
            .unwrap()
            .push((ts, kind.to_owned(), body.clone()));
    }
}

impl Events {
    pub(crate) fn kinds(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(_, kind, _)| kind.clone())
            .collect()
    }
}

pub(crate) struct TestHub {
    pub(crate) hub: Arc<Hub>,
    pub(crate) clock: Arc<ManualMsClock>,
    pub(crate) events: Arc<Events>,
}

pub(crate) fn hub() -> TestHub {
    hub_with(Net::public(), HubConfig::default())
}

pub(crate) fn hub_with(net: Net, config: HubConfig) -> TestHub {
    let clock = Arc::new(ManualMsClock::new(T0_MS));
    let events = Arc::new(Events::default());
    let store = HubStore::open_in_memory(config.store_cap_bytes).unwrap();
    let hub = Hub::with_parts(
        Arc::new(Mutex::new(store)),
        net,
        clock.clone(),
        events.clone(),
        SecretHash::of_secret_hex(SECRET).unwrap(),
        config,
        vec![Role::HubUptime, Role::HubErrors],
    );
    TestHub {
        hub: Arc::new(hub),
        clock,
        events,
    }
}

/// A hub that keeps its notices in its own store, as the hub service does
/// (ADR-057), with the error role only.
pub(crate) fn hub_with_notice_log() -> Arc<Hub> {
    let store = HubStore::open_in_memory(64 * 1024 * 1024).unwrap();
    let store = Arc::new(Mutex::new(store));
    let sink = Arc::new(super::notices::NoticeLog::new(Arc::clone(&store)));
    Arc::new(Hub::with_parts(
        store,
        Net::public(),
        Arc::new(ManualMsClock::new(T0_MS)),
        sink,
        SecretHash::of_secret_hex(SECRET).unwrap(),
        HubConfig::default(),
        vec![Role::HubErrors],
    ))
}

/// A self-signed Ed25519 certificate for `localhost` and 127.0.0.1.
pub(crate) struct TestCert {
    pub(crate) der: Vec<u8>,
    pub(crate) pkcs8: Vec<u8>,
}

/// A certificate valid from `not_before` to `not_after` (Unix seconds).
pub(crate) fn test_cert(not_before: i64, not_after: i64) -> TestCert {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let ed25519 = tlv(0x30, &tlv(0x06, &[0x2b, 0x65, 0x70]));
    let name = tlv(
        0x30,
        &tlv(
            0x31,
            &tlv(
                0x30,
                &[tlv(0x06, &[0x55, 0x04, 0x03]), tlv(0x0c, b"senvakara test")].concat(),
            ),
        ),
    );
    let validity = tlv(0x30, &[time(not_before), time(not_after)].concat());
    let mut public_key = vec![0u8];
    public_key.extend_from_slice(key.public_key().as_ref());
    let spki = tlv(0x30, &[ed25519.clone(), tlv(0x03, &public_key)].concat());
    let names = tlv(
        0x30,
        &[tlv(0x82, b"localhost"), tlv(0x87, &[127, 0, 0, 1])].concat(),
    );
    let san = tlv(
        0x30,
        &[tlv(0x06, &[0x55, 0x1d, 0x11]), tlv(0x04, &names)].concat(),
    );
    let extensions = tlv(0xa3, &tlv(0x30, &san));
    let tbs = tlv(
        0x30,
        &[
            tlv(0xa0, &tlv(0x02, &[2])),
            tlv(0x02, &[0x01, 0x23, 0x45, 0x67]),
            ed25519.clone(),
            name.clone(),
            validity,
            name,
            spki,
            extensions,
        ]
        .concat(),
    );
    let mut signature = vec![0u8];
    signature.extend_from_slice(key.sign(&tbs).as_ref());
    let der = tlv(0x30, &[tbs, ed25519, tlv(0x03, &signature)].concat());
    TestCert {
        der,
        pkcs8: pkcs8.as_ref().to_vec(),
    }
}

/// One DER element.
fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let length = body.len();
    if length < 0x80 {
        out.push(length as u8);
    } else if length < 0x100 {
        out.extend([0x81, length as u8]);
    } else {
        out.extend([0x82, (length >> 8) as u8, length as u8]);
    }
    out.extend_from_slice(body);
    out
}

/// UTCTime before 2050, GeneralizedTime from then on (RFC 5280).
fn time(unix_secs: i64) -> Vec<u8> {
    let date = senvakara_monitor_core::security::utc_date(unix_secs).replace('-', "");
    let of_day = unix_secs.rem_euclid(86_400);
    let clock = format!(
        "{:02}{:02}{:02}",
        of_day / 3_600,
        of_day % 3_600 / 60,
        of_day % 60
    );
    let year: i64 = date[..4].parse().unwrap();
    if (1950..2050).contains(&year) {
        tlv(0x17, format!("{}{clock}Z", &date[2..]).as_bytes())
    } else {
        tlv(0x18, format!("{date}{clock}Z").as_bytes())
    }
}

/// A plain HTTP stand-in: answers each connection, in order, with the next
/// of `answers`, after reading the request head. `None` accepts and stays
/// silent for 5 s.
pub(crate) fn serve_http(answers: Vec<Option<Vec<u8>>>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        for answer in answers {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            read_head(&mut stream);
            match answer {
                Some(bytes) => {
                    let _ = stream.write_all(&bytes);
                }
                None => thread::sleep(Duration::from_secs(5)),
            }
        }
    });
    address
}

/// A TLS stand-in with `cert`: handshakes with each of `connections`
/// clients and answers an HTTP request with `answer` when one is given.
pub(crate) fn serve_tls(
    cert: &TestCert,
    answer: Option<Vec<u8>>,
    connections: usize,
) -> SocketAddr {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.pkcs8.clone())),
        )
        .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        for _ in 0..connections {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let Ok(connection) = rustls::ServerConnection::new(Arc::clone(&config)) else {
                return;
            };
            let mut tls = rustls::StreamOwned::new(connection, stream);
            match &answer {
                Some(bytes) => {
                    read_head(&mut tls);
                    let _ = tls.write_all(bytes);
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                }
                None => {
                    let mut sink = [0u8; 64];
                    let _ = tls.read(&mut sink);
                }
            }
        }
    });
    address
}

/// Reads until the end of a request head (or 5 s of silence).
fn read_head(stream: &mut impl Read) {
    let mut seen = Vec::new();
    let mut byte = [0u8; 1];
    while !seen.ends_with(b"\r\n\r\n") && seen.len() < 16 * 1024 {
        match stream.read(&mut byte) {
            Ok(1) => seen.push(byte[0]),
            _ => return,
        }
    }
}

/// An HTTP/1.1 answer with `status` and `body`.
pub(crate) fn answer(status: u16, headers: &str, body: &str) -> Option<Vec<u8>> {
    Some(
        format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
            body.len()
        )
        .into_bytes(),
    )
}
