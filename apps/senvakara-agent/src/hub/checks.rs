//! The check engine of the hub (MON-IMPL-42, MONITORING.md §5.2): HTTP and
//! HTTPS, TCP port, DNS, certificate expiry and ping, each producing one
//! [`CheckResult`]. Heartbeats are not run here: their calls arrive at the
//! intake listener and silence is judged by the scheduler.
//!
//! Every check that connects goes through the SSRF rule (`vet.rs`). A
//! check runs on one worker thread of a fixed pool (`schedule.rs`) and is
//! bounded by its own time-out.

mod body;
mod cert;
pub(crate) mod der;
mod http;
mod net;
mod ping;
mod schedule;
pub(crate) mod spec;
mod vet;

pub(crate) use schedule::start;

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::crypto::CryptoProvider;
use rustls::RootCertStore;
use senvakara_monitor_core::protocol::{CheckSpec, Target};
use senvakara_monitor_core::uptime::CheckResult;

/// Longest reason kept with a result, in bytes.
const MAX_REASON: usize = 300;

/// The trust and crypto every TLS check uses.
pub(crate) struct Net {
    pub(crate) provider: Arc<CryptoProvider>,
    pub(crate) roots: Arc<RootCertStore>,
    /// DER of the roots for ureq; empty means the webpki roots.
    extra_roots: Vec<Vec<u8>>,
}

impl Net {
    /// The public internet: Mozilla's roots from `webpki-roots`.
    pub(crate) fn public() -> Self {
        Self {
            provider: Arc::new(rustls::crypto::ring::default_provider()),
            roots: Arc::new(RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            }),
            extra_roots: Vec::new(),
        }
    }

    /// Trusts only the certificate `der` (tests with a stand-in server).
    #[cfg(test)]
    pub(crate) fn trusting(der: &[u8]) -> Self {
        let mut roots = RootCertStore::empty();
        let _ = roots.add(rustls::pki_types::CertificateDer::from(der.to_vec()));
        Self {
            provider: Arc::new(rustls::crypto::ring::default_provider()),
            roots: Arc::new(roots),
            extra_roots: vec![der.to_vec()],
        }
    }

    fn ureq_tls(&self) -> ureq::tls::TlsConfig {
        use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};
        let roots = if self.extra_roots.is_empty() {
            RootCerts::WebPki
        } else {
            let certs: Vec<Certificate<'static>> = self
                .extra_roots
                .iter()
                .map(|der| Certificate::from_der(der).to_owned())
                .collect();
            RootCerts::new_with_certs(&certs)
        };
        TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(roots)
            .build()
    }
}

/// What one run found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Measured {
    pub(crate) result: CheckResult,
    /// Days until the certificate expires, for certificate checks that
    /// received one.
    pub(crate) days_left: Option<i64>,
}

/// How a run failed.
enum Failed {
    Down(String),
    NotRun(String),
}

/// Runs `spec` once, stamped `now_ms`. Blocking for at most about the
/// check's time-out.
pub(crate) fn run(spec: &CheckSpec, net: &Net, now_ms: i64) -> Measured {
    let timeout = Duration::from_secs(u64::from(spec.timeout_secs.clamp(1, 60)));
    let deadline = Instant::now() + timeout;
    let mut days_left = None;
    let found = match &spec.target {
        Target::Http(target) => http::check(spec, target, net, deadline).map_err(Failed::Down),
        Target::Tcp { host, port } => {
            net::tcp(host, *port, spec.allow_private, timeout).map_err(Failed::Down)
        }
        Target::Dns { name, expect } => net::dns(name, *expect, timeout).map_err(Failed::Down),
        Target::Certificate {
            host,
            port,
            warn_days,
        } => vet::vetted(host, *port, spec.allow_private, timeout)
            .and_then(|address| cert::expiry(net, host, address, timeout, now_ms.div_euclid(1000)))
            .map_err(Failed::Down)
            .and_then(|expiry| {
                days_left = Some(expiry.days_left);
                judge_expiry(&expiry, *warn_days)
            }),
        Target::Ping { host } => match vet::vetted(host, 0, spec.allow_private, timeout) {
            Ok(address) => match ping::echo(address, timeout) {
                Ok(echo) => echo.map_err(Failed::Down),
                Err(why) => Err(Failed::NotRun(why)),
            },
            Err(why) => Err(Failed::Down(why)),
        },
        Target::Heartbeat { .. } => Err(Failed::NotRun(
            "a heartbeat is judged by its calls".to_owned(),
        )),
    };
    let result = match found {
        Ok(response_ms) => CheckResult::up(now_ms, response_ms),
        Err(Failed::Down(reason)) => CheckResult::down(now_ms, cut(reason)),
        Err(Failed::NotRun(reason)) => CheckResult::not_run(now_ms, cut(reason)),
    };
    Measured { result, days_left }
}

fn judge_expiry(expiry: &cert::Expiry, warn_days: u32) -> Result<u32, Failed> {
    let days = expiry.days_left;
    if days < 0 {
        return Err(Failed::Down(format!(
            "the certificate expired {} days ago, on {}",
            -days, expiry.date
        )));
    }
    if let Some(why) = &expiry.untrusted {
        return Err(Failed::Down(why.clone()));
    }
    if days < i64::from(warn_days) {
        return Err(Failed::Down(format!(
            "the certificate expires in {days} days, on {}",
            expiry.date
        )));
    }
    Ok(expiry.handshake_ms)
}

/// A connect failure as a short fixed sentence.
pub(crate) fn connect_error(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::ConnectionRefused => "connection refused".to_owned(),
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => {
            "the connection was closed by the other side".to_owned()
        }
        _ if timed_out(error) => "the connection timed out".to_owned(),
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => {
            "the host cannot be reached".to_owned()
        }
        _ => "the connection failed".to_owned(),
    }
}

pub(crate) fn timed_out(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn cut(mut text: String) -> String {
    if text.len() > MAX_REASON {
        let mut end = MAX_REASON;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

#[cfg(test)]
mod tests;
