//! A fake Remote Desktop server, so the app's Remote Desktop dialogs (first
//! trust prompt, changed certificate, downgrade warnings) can be tried without
//! a real server.
//!
//! It answers the X.224 connection request with the chosen security, runs a TLS
//! handshake with a self-signed certificate and prints that certificate's
//! fingerprint in the helper's format. It is NOT an RDP server: there is no
//! CredSSP and no session, so a real connect attempt ends after TLS. It listens
//! on 127.0.0.1 only. The certificate is throw-away test material for
//! localhost; never reuse it anywhere else.
//!
//! ```text
//! cargo run --example fake_rdp -- [--port N] [--security tls|nla|legacy|none] [--cert FILE]
//! ```

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;

const USAGE: &str = "usage: fake_rdp [--port N] [--security tls|nla|legacy|none] [--cert FILE]";
/// Largest X.224 request accepted, TPKT header included.
const MAX_REQUEST: usize = 1024;
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
const DRAIN_TIME: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq)]
enum Security {
    Tls,
    Nla,
    Legacy,
    None,
}

impl Security {
    fn name(self) -> &'static str {
        match self {
            Security::Tls => "tls",
            Security::Nla => "nla",
            Security::Legacy => "legacy",
            Security::None => "none",
        }
    }

    /// TPKT + X.224 Connection Confirm, with RDP_NEG_RSP selecting the protocol
    /// (PROTOCOL_RDP 0, SSL 1, HYBRID 2), or without negotiation data.
    fn confirm(self) -> Vec<u8> {
        let protocol: u32 = match self {
            Security::Tls => 1,
            Security::Nla => 2,
            Security::Legacy => 0,
            Security::None => {
                return vec![0x03, 0x00, 0x00, 0x0B, 0x06, 0xD0, 0, 0, 0x12, 0x34, 0x00];
            }
        };
        let mut out = vec![0x03, 0x00, 0x00, 0x13, 0x0E, 0xD0, 0, 0, 0x12, 0x34, 0x00];
        out.extend_from_slice(&[0x02, 0x00, 0x08, 0x00]);
        out.extend_from_slice(&protocol.to_le_bytes());
        out
    }

    fn uses_tls(self) -> bool {
        matches!(self, Security::Tls | Security::Nla)
    }
}

struct Options {
    port: u16,
    security: Security,
    cert: Option<String>,
}

fn parse_args() -> Result<Options, String> {
    let mut options = Options {
        port: 33890,
        security: Security::Tls,
        cert: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let mut value = || args.next().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--port" => {
                options.port = value()?.parse().map_err(|_| "bad --port".to_owned())?;
            }
            "--security" => {
                options.security = match value()?.as_str() {
                    "tls" => Security::Tls,
                    "nla" => Security::Nla,
                    "legacy" => Security::Legacy,
                    "none" => Security::None,
                    other => return Err(format!("unknown security {other:?}")),
                };
            }
            "--cert" => options.cert = Some(value()?),
            _ => return Err(format!("unknown option {flag:?}")),
        }
    }
    Ok(options)
}

/// The helper's fingerprint format: `SHA256:` and 32 uppercase hex pairs.
fn fingerprint(der: &[u8]) -> String {
    let pairs: Vec<String> = Sha256::digest(der)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    format!("SHA256:{}", pairs.join(":"))
}

/// Loads the certificate and key from `path` when it exists, else generates
/// them (and writes them there when a path was given).
fn identity(
    path: Option<&str>,
) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), String> {
    if let Some(path) = path.filter(|path| Path::new(path).exists()) {
        let pem = std::fs::read(path).map_err(|error| format!("cannot read {path}: {error}"))?;
        let cert = CertificateDer::from_pem_slice(&pem)
            .map_err(|error| format!("no certificate in {path}: {error}"))?;
        let key = PrivateKeyDer::from_pem_slice(&pem)
            .map_err(|error| format!("no private key in {path}: {error}"))?;
        return Ok((cert, key));
    }
    let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
        .map_err(|error| format!("cannot generate a certificate: {error}"))?;
    if let Some(path) = path {
        let pem = format!(
            "{}{}",
            generated.cert.pem(),
            generated.signing_key.serialize_pem()
        );
        std::fs::write(path, pem).map_err(|error| format!("cannot write {path}: {error}"))?;
    }
    let key = PrivateKeyDer::try_from(generated.signing_key.serialize_der())
        .map_err(|error| format!("bad generated key: {error}"))?;
    Ok((generated.cert.der().clone(), key))
}

/// The ring crypto provider; rustls deprecates it only for lack of
/// post-quantum key exchange (same reasoning as `src/tls.rs`).
#[allow(deprecated)]
fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Reads one TPKT frame (the X.224 connection request); `None` when it is
/// malformed, too long or does not arrive.
async fn read_request(tcp: &mut TcpStream) -> Option<()> {
    let mut header = [0u8; 4];
    timeout(STEP_TIMEOUT, tcp.read_exact(&mut header))
        .await
        .ok()?
        .ok()?;
    let length = usize::from(u16::from_be_bytes([header[2], header[3]]));
    if header[0] != 3 || !(4..=MAX_REQUEST).contains(&length) {
        return None;
    }
    let mut body = vec![0u8; length - 4];
    timeout(STEP_TIMEOUT, tcp.read_exact(&mut body))
        .await
        .ok()?
        .ok()?;
    Some(())
}

/// Serves one connection and says how far it got.
async fn serve(mut tcp: TcpStream, security: Security, acceptor: TlsAcceptor) -> &'static str {
    if read_request(&mut tcp).await.is_none() {
        return "no valid connection request, closed";
    }
    if timeout(STEP_TIMEOUT, tcp.write_all(&security.confirm()))
        .await
        .is_err()
    {
        return "could not send the answer, closed";
    }
    if !security.uses_tls() {
        return "answered, closed";
    }
    let mut tls = match timeout(STEP_TIMEOUT, acceptor.accept(tcp)).await {
        Ok(Ok(tls)) => tls,
        Ok(Err(_)) => return "client closed or refused during TLS handshake",
        Err(_) => return "TLS handshake timed out",
    };
    // Read and discard whatever arrives; the bytes are never looked at.
    let drain = async {
        let mut sink = [0u8; 4096];
        while matches!(tls.read(&mut sink).await, Ok(n) if n > 0) {}
    };
    let _ = timeout(DRAIN_TIME, drain).await;
    "negotiated, TLS handshake done, closed"
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let options = match parse_args() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}\n{USAGE}");
            std::process::exit(2);
        }
    };
    let (cert, key) = identity(options.cert.as_deref()).unwrap_or_else(|message| {
        eprintln!("{message}");
        std::process::exit(1);
    });
    let print = fingerprint(&cert);
    let config = ServerConfig::builder_with_provider(ring_provider())
        .with_safe_default_protocol_versions()
        .and_then(|builder| {
            builder
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
        })
        .unwrap_or_else(|error| {
            eprintln!("bad TLS configuration: {error}");
            std::process::exit(1);
        });
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind(("127.0.0.1", options.port))
        .await
        .unwrap_or_else(|error| {
            eprintln!("cannot listen on 127.0.0.1:{}: {error}", options.port);
            std::process::exit(1);
        });
    println!(
        "listening on 127.0.0.1:{} security={} fingerprint={print}",
        options.port,
        options.security.name()
    );
    loop {
        let Ok((tcp, _)) = listener.accept().await else {
            continue;
        };
        let (security, acceptor) = (options.security, acceptor.clone());
        tokio::spawn(async move {
            println!("connection: {}", serve(tcp, security, acceptor).await);
        });
    }
}
