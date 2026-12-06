//! TLS with a pinned server certificate.
//!
//! RDP servers mostly present self-signed certificates, so there is no CA
//! chain to check. Instead the app pins the SHA-256 fingerprint of the leaf
//! certificate the user trusted, and [`PinVerifier`] enforces it inside the
//! handshake: rustls aborts before the client sends anything but its hello and
//! an alert when the certificate is not the pinned one. The handshake
//! signature is still verified against that certificate's key, so a peer that
//! only replays the certificate without holding its private key is refused.
//! No session resumption, no key log, ring provider only.

use std::io;
use std::sync::{Arc, Mutex};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::Resumption;
use rustls::crypto::{self, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use x509_cert::der::Decode;
use x509_cert::Certificate;

/// The fingerprint of a DER certificate: `SHA256:` and 32 uppercase hex
/// pairs separated by colons.
pub fn fingerprint(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    let pairs: Vec<String> = digest.iter().map(|byte| format!("{byte:02X}")).collect();
    format!("SHA256:{}", pairs.join(":"))
}

/// Whether `text` has the exact shape [`fingerprint`] produces.
pub fn is_fingerprint(text: &str) -> bool {
    let Some(hex) = text.strip_prefix("SHA256:") else {
        return false;
    };
    let pairs: Vec<&str> = hex.split(':').collect();
    pairs.len() == 32
        && pairs.iter().all(|pair| {
            pair.len() == 2
                && pair
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
        })
}

/// The ring crypto provider. rustls 0.23.48 deprecates it only because ring
/// has no post-quantum key exchange; ring is required here so the build needs
/// no aws-lc (NASM/CMake), so classical ECDHE it is.
#[allow(deprecated)]
fn ring_provider() -> Arc<CryptoProvider> {
    Arc::new(crypto::ring::default_provider())
}

/// What the verifier saw during one handshake.
#[derive(Debug, Default)]
struct Seen {
    /// The leaf certificate the server presented.
    leaf: Option<CertificateDer<'static>>,
    /// The leaf matched the pin.
    matched: bool,
}

/// Accepts exactly one certificate: the leaf whose fingerprint is the pin.
/// Without a pin (probe) it records the certificate and refuses it, so the
/// handshake stops before any data is exchanged.
#[derive(Debug)]
pub struct PinVerifier {
    pin: Option<String>,
    provider: Arc<CryptoProvider>,
    seen: Mutex<Seen>,
}

impl PinVerifier {
    pub fn new(pin: Option<&str>) -> Self {
        Self {
            pin: pin.map(str::to_owned),
            provider: ring_provider(),
            seen: Mutex::new(Seen::default()),
        }
    }

    fn pinned(&self, cert: &CertificateDer<'_>) -> bool {
        self.pin.as_deref() == Some(fingerprint(cert).as_str())
    }
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let matched = self.pinned(end_entity);
        {
            let mut seen = self.seen.lock().unwrap();
            seen.leaf = Some(end_entity.clone().into_owned());
            seen.matched = matched;
        }
        if matched {
            Ok(ServerCertVerified::assertion())
        } else {
            // Probe and mismatch alike: abort the handshake here.
            Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // rustls only calls this after verify_server_cert accepted `cert`;
        // checking the pin again keeps that true even if it ever did not.
        if !self.pinned(cert) {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if !self.pinned(cert) {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
        crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Why the TLS upgrade did not give a pinned stream.
#[derive(Debug)]
pub enum TlsFailure {
    /// No pin was given: the presented leaf certificate (DER), handshake aborted.
    Probed(Vec<u8>),
    /// The server presented another certificate than the pinned one.
    Changed,
    /// The certificate matched but the handshake failed anyway (for example a
    /// bad handshake signature: the peer does not hold the key), or I/O failed.
    Handshake(io::Error),
}

/// The client configuration: ring provider, safe default protocol versions
/// (TLS 1.2 and 1.3), the pin verifier, no client certificate, no resumption,
/// no key log.
pub fn client_config(verifier: Arc<PinVerifier>) -> Result<ClientConfig, rustls::Error> {
    let mut config = ClientConfig::builder_with_provider(ring_provider())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.resumption = Resumption::disabled();
    config.key_log = Arc::new(rustls::NoKeyLog);
    config.enable_early_data = false;
    Ok(config)
}

/// Runs the TLS handshake on `stream` and returns the stream with the leaf
/// certificate (DER) it was established with. With `pin = None` the
/// handshake is always aborted and the certificate comes back in
/// [`TlsFailure::Probed`].
pub async fn upgrade<S>(
    stream: S,
    host: &str,
    pin: Option<&str>,
) -> Result<(TlsStream<S>, Vec<u8>), TlsFailure>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let verifier = Arc::new(PinVerifier::new(pin));
    let config = client_config(verifier.clone())
        .map_err(|_| TlsFailure::Handshake(io::Error::other("TLS configuration failed")))?;
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| TlsFailure::Handshake(io::Error::other("invalid host name")))?;
    let result = TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await;
    let tls = match result {
        Ok(tls) => tls,
        Err(error) => {
            let seen = verifier.seen.lock().unwrap();
            return Err(match (&seen.leaf, seen.matched, pin) {
                (Some(leaf), _, None) => TlsFailure::Probed(leaf.to_vec()),
                (Some(_), false, Some(_)) => TlsFailure::Changed,
                _ => TlsFailure::Handshake(error),
            });
        }
    };
    let Some(pin) = pin else {
        // Unreachable: without a pin the verifier refuses every certificate.
        return Err(TlsFailure::Handshake(io::Error::other(
            "probe completed a handshake",
        )));
    };
    // Check again on the established connection, and take the key for CredSSP
    // from exactly this certificate.
    let leaf = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|certs| certs.first())
        .map(|cert| cert.to_vec());
    match leaf {
        Some(leaf) if fingerprint(&leaf) == pin => Ok((tls, leaf)),
        _ => Err(TlsFailure::Changed),
    }
}

/// The parts of a certificate the app shows, and the key CredSSP binds to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertSummary {
    pub fingerprint: String,
    pub subject: String,
    pub issuer: String,
    /// `YYYY-MM-DDTHH:MM:SSZ`.
    pub not_after: String,
    /// The subjectPublicKey bits of the SubjectPublicKeyInfo.
    pub public_key: Vec<u8>,
}

/// Parses a DER certificate. `None` when it is not a valid X.509 certificate
/// or its public key is not a whole number of bytes.
pub fn summarize(der: &[u8]) -> Option<CertSummary> {
    let cert = Certificate::from_der(der).ok()?;
    let tbs = cert.tbs_certificate();
    let public_key = tbs
        .subject_public_key_info()
        .subject_public_key
        .as_bytes()?
        .to_vec();
    Some(CertSummary {
        fingerprint: fingerprint(der),
        subject: tbs.subject().to_string(),
        issuer: tbs.issuer().to_string(),
        not_after: tbs.validity().not_after.to_date_time().to_string(),
        public_key,
    })
}

#[cfg(test)]
pub(crate) mod tests;
