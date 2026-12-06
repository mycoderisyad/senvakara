use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{ServerConfig, SupportedProtocolVersion};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use super::*;

/// SEQUENCE { INTEGER 5 }, hashed independently with Python's hashlib.
const KNOWN_DER: [u8; 5] = [0x30, 0x03, 0x02, 0x01, 0x05];
const KNOWN_FINGERPRINT: &str = "SHA256:41:7C:77:63:C4:E3:20:A6:B7:47:B3:CB:0C:6D:22:F9:37:41:B2:9A:32:B4:85:94:B8:EB:4C:14:4F:E6:D7:29";

#[test]
fn the_fingerprint_is_uppercase_colon_separated_sha256() {
    assert_eq!(fingerprint(&KNOWN_DER), KNOWN_FINGERPRINT);
    assert!(is_fingerprint(KNOWN_FINGERPRINT));
}

#[test]
fn only_the_exact_fingerprint_shape_is_accepted() {
    assert!(!is_fingerprint(""));
    assert!(!is_fingerprint(&KNOWN_FINGERPRINT.to_lowercase()));
    assert!(!is_fingerprint(
        &KNOWN_FINGERPRINT.replace("SHA256:", "SHA1:")
    ));
    assert!(!is_fingerprint(
        &KNOWN_FINGERPRINT[..KNOWN_FINGERPRINT.len() - 3]
    ));
    assert!(!is_fingerprint(&format!("{KNOWN_FINGERPRINT}:00")));
    assert!(!is_fingerprint(&KNOWN_FINGERPRINT.replace(':', "-")));
}

/// A self-signed certificate and, separately, a key that may or may not be its own.
pub(crate) struct Identity {
    pub(crate) cert: CertificateDer<'static>,
    pub(crate) key: PrivateKeyDer<'static>,
    public_key: Vec<u8>,
}

pub(crate) fn identity() -> Identity {
    let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    Identity {
        cert: generated.cert.der().clone(),
        key: PrivatePkcs8KeyDer::from(generated.signing_key.serialize_der()).into(),
        public_key: generated.signing_key.public_key_raw().to_vec(),
    }
}

/// Serves `cert` with `key` without the consistency check rustls does in
/// `with_single_cert`, so a server can present a certificate it has no key for.
#[derive(Debug)]
pub(crate) struct Fixed(Arc<CertifiedKey>);

impl ResolvesServerCert for Fixed {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }
}

/// A TLS server configuration that presents `cert` and signs with `key`.
pub(crate) fn acceptor(
    cert: CertificateDer<'static>,
    key: &PrivateKeyDer<'static>,
    versions: &[&'static SupportedProtocolVersion],
) -> TlsAcceptor {
    let signing_key = rustls::crypto::ring::sign::any_supported_type(key).unwrap();
    let certified = Arc::new(CertifiedKey::new(vec![cert], signing_key));
    let config = ServerConfig::builder_with_provider(ring_provider())
        .with_protocol_versions(versions)
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Fixed(certified)));
    TlsAcceptor::from(Arc::new(config))
}

/// Starts a one-connection TLS server and returns its port and a handle that
/// yields the application data it received (empty when the handshake failed).
async fn server(
    cert: CertificateDer<'static>,
    key: &PrivateKeyDer<'static>,
    versions: &[&'static SupportedProtocolVersion],
) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
    let acceptor = acceptor(cert, key, versions);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        if let Ok(mut tls) = acceptor.accept(tcp).await {
            let _ = tls.read_to_end(&mut received).await;
        }
        received
    });
    (port, handle)
}

/// Connects with `pin`; on success sends application data and closes.
async fn client(port: u16, pin: Option<&str>) -> Result<Vec<u8>, TlsFailure> {
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (mut tls, leaf) = upgrade(tcp, "localhost", pin).await?;
    tls.write_all(b"app-data").await.unwrap();
    tls.shutdown().await.unwrap();
    Ok(leaf)
}

pub(crate) const BOTH: &[&SupportedProtocolVersion] =
    &[&rustls::version::TLS13, &rustls::version::TLS12];

#[tokio::test]
async fn the_pinned_certificate_completes_the_handshake() {
    let a = identity();
    let pin = fingerprint(&a.cert);
    let (port, received) = server(a.cert.clone(), &a.key, BOTH).await;
    let leaf = client(port, Some(&pin)).await.unwrap();
    assert_eq!(leaf, a.cert.to_vec());
    assert_eq!(received.await.unwrap(), b"app-data");
}

#[tokio::test]
async fn another_fingerprint_is_refused_before_any_data_is_sent() {
    let a = identity();
    let other = fingerprint(&identity().cert);
    let (port, received) = server(a.cert.clone(), &a.key, BOTH).await;
    let result = client(port, Some(&other)).await;
    assert!(matches!(result, Err(TlsFailure::Changed)), "{result:?}");
    assert!(received.await.unwrap().is_empty());
}

#[tokio::test]
async fn a_server_without_the_certificates_key_is_refused_on_tls13() {
    let a = identity();
    let b = identity();
    let pin = fingerprint(&a.cert);
    let (port, received) = server(a.cert.clone(), &b.key, &[&rustls::version::TLS13]).await;
    let result = client(port, Some(&pin)).await;
    assert!(
        matches!(result, Err(TlsFailure::Handshake(_))),
        "{result:?}"
    );
    assert!(received.await.unwrap().is_empty());
}

#[tokio::test]
async fn a_server_without_the_certificates_key_is_refused_on_tls12() {
    let a = identity();
    let b = identity();
    let pin = fingerprint(&a.cert);
    let (port, received) = server(a.cert.clone(), &b.key, &[&rustls::version::TLS12]).await;
    let result = client(port, Some(&pin)).await;
    assert!(
        matches!(result, Err(TlsFailure::Handshake(_))),
        "{result:?}"
    );
    assert!(received.await.unwrap().is_empty());
}

#[tokio::test]
async fn a_probe_captures_the_certificate_and_aborts_the_handshake() {
    let a = identity();
    let (port, received) = server(a.cert.clone(), &a.key, BOTH).await;
    let result = client(port, None).await;
    let Err(TlsFailure::Probed(der)) = result else {
        panic!("expected a probed certificate, got {result:?}");
    };
    assert_eq!(der, a.cert.to_vec());
    assert!(received.await.unwrap().is_empty());

    let summary = summarize(&der).unwrap();
    assert_eq!(summary.fingerprint, fingerprint(&a.cert));
    assert!(summary.subject.contains("rcgen"), "{}", summary.subject);
    assert_eq!(summary.not_after.len(), "2026-01-01T00:00:00Z".len());
    // CredSSP binds to exactly the certificate's subjectPublicKey bits.
    assert_eq!(summary.public_key, a.public_key);
}

#[test]
fn a_certificate_that_is_not_x509_has_no_summary() {
    assert_eq!(summarize(&KNOWN_DER), None);
    assert_eq!(summarize(&[]), None);
}
