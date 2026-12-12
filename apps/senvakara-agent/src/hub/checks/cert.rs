//! The certificate check: days until the leaf certificate of `host:port`
//! expires, read from a TLS handshake (MONITORING.md §5.2).
//!
//! The handshake uses rustls with the webpki roots. Its verifier keeps a
//! copy of the leaf before it judges the chain, so an expired or untrusted
//! certificate still reports its days left; the check is then down with
//! the reason. `notAfter` is read by monitor-core's `cert_not_after`.

use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme};
use senvakara_monitor_core::security::{cert_not_after, utc_date};

use super::Net;

/// What the handshake found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Expiry {
    /// Whole days from now to `notAfter`, negative once it has passed.
    pub(crate) days_left: i64,
    /// `notAfter` as `YYYY-MM-DD`.
    pub(crate) date: String,
    /// Why the chain was refused, when it was.
    pub(crate) untrusted: Option<String>,
    pub(crate) handshake_ms: u32,
}

/// Connects to `address`, handshakes as `host` and reads the leaf.
///
/// Fails with a sentence when no certificate was received or it cannot be
/// read. Blocking, at most about `timeout`.
pub(crate) fn expiry(
    net: &Net,
    host: &str,
    address: SocketAddr,
    timeout: Duration,
    now_secs: i64,
) -> Result<Expiry, String> {
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| "the host is not a valid TLS server name".to_owned())?;
    let inner = WebPkiServerVerifier::builder_with_provider(
        Arc::clone(&net.roots),
        Arc::clone(&net.provider),
    )
    .build()
    .map_err(|_| "the hub has no usable root certificates".to_owned())?;
    let capture = Arc::new(Capture {
        inner,
        leaf: Mutex::new(None),
    });
    let config = ClientConfig::builder_with_provider(Arc::clone(&net.provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| "the TLS settings of the hub are not usable".to_owned())?
        .dangerous()
        .with_custom_certificate_verifier(capture.clone())
        .with_no_client_auth();
    let started = Instant::now();
    let refused = handshake(config, name, address, timeout).err();
    let handshake_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    let leaf = capture.leaf.lock().unwrap().take();
    let Some(leaf) = leaf else {
        return Err(refused.unwrap_or_else(|| "no certificate was received".to_owned()));
    };
    let expires = cert_not_after(&leaf).ok_or("the certificate's expiry date cannot be read")?;
    Ok(Expiry {
        days_left: (expires - now_secs).div_euclid(86_400),
        date: utc_date(expires),
        untrusted: refused,
        handshake_ms,
    })
}

fn handshake(
    config: ClientConfig,
    name: ServerName<'static>,
    address: SocketAddr,
    timeout: Duration,
) -> Result<(), String> {
    let mut socket = TcpStream::connect_timeout(&address, timeout)
        .map_err(|error| super::connect_error(&error))?;
    socket
        .set_read_timeout(Some(timeout))
        .and_then(|()| socket.set_write_timeout(Some(timeout)))
        .map_err(|_| "the connection cannot be set up".to_owned())?;
    let mut connection = ClientConnection::new(Arc::new(config), name)
        .map_err(|_| "the TLS handshake cannot start".to_owned())?;
    let deadline = Instant::now() + timeout;
    while connection.is_handshaking() {
        if Instant::now() > deadline {
            return Err("the TLS handshake timed out".to_owned());
        }
        if let Err(error) = connection.complete_io(&mut socket) {
            return Err(
                match error
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<rustls::Error>())
                {
                    Some(tls) => format!("the certificate is not accepted ({tls})"),
                    None if super::timed_out(&error) => "the TLS handshake timed out".to_owned(),
                    None => "the TLS handshake failed".to_owned(),
                },
            );
        }
    }
    connection.send_close_notify();
    let _ = connection.complete_io(&mut socket);
    let _ = socket.flush();
    Ok(())
}

/// The webpki verifier, with a copy of the leaf kept before it judges.
#[derive(Debug)]
struct Capture {
    inner: Arc<WebPkiServerVerifier>,
    leaf: Mutex<Option<Vec<u8>>>,
}

impl ServerCertVerifier for Capture {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        *self.leaf.lock().unwrap() = Some(end_entity.to_vec());
        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}
