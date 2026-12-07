//! The steps before credentials, against a fake server that answers the X.224
//! request and then (maybe) TLS. No test here gets as far as CredSSP.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use super::*;
use crate::tls::tests::{acceptor, identity, Identity, BOTH};

/// PROTOCOL_RDP: Standard RDP Security, an empty set of flags.
const PROTOCOL_RDP: u32 = 0;
const SSL: u32 = 1;
const HYBRID: u32 = 2;
/// RDP_NEG_FAILURE code: the server only does Standard RDP Security.
const SSL_NOT_ALLOWED_BY_SERVER: u32 = 2;

/// TPKT + X.224 Connection Confirm + RDP_NEG_RSP selecting `protocol`.
fn confirm(protocol: u32) -> Vec<u8> {
    let mut out = vec![0x03, 0x00, 0x00, 0x13, 0x0E, 0xD0, 0, 0, 0x12, 0x34, 0x00];
    out.extend_from_slice(&[0x02, 0x00, 0x08, 0x00]);
    out.extend_from_slice(&protocol.to_le_bytes());
    out
}

/// TPKT + X.224 Connection Confirm with no negotiation data at all, as old
/// servers send it: it means Standard RDP Security.
fn bare_confirm() -> Vec<u8> {
    vec![0x03, 0x00, 0x00, 0x0B, 0x06, 0xD0, 0, 0, 0x12, 0x34, 0x00]
}

/// TPKT + X.224 Connection Confirm + RDP_NEG_FAILURE with `code`.
fn refusal(code: u32) -> Vec<u8> {
    let mut out = vec![0x03, 0x00, 0x00, 0x13, 0x0E, 0xD0, 0, 0, 0x12, 0x34, 0x00];
    out.extend_from_slice(&[0x03, 0x00, 0x08, 0x00]);
    out.extend_from_slice(&code.to_le_bytes());
    out
}

/// What the fake server saw.
struct Seen {
    /// The client's X.224 Connection Request.
    request: Vec<u8>,
    /// Application data after a completed TLS handshake; `None` when no
    /// handshake completed.
    tls_data: Option<Vec<u8>>,
}

/// Answers one X.224 request with `reply`, then tries TLS with `identity`.
async fn fake_server(reply: Vec<u8>, identity: &Identity) -> (u16, JoinHandle<Seen>) {
    let acceptor = acceptor(identity.cert.clone(), &identity.key, BOTH);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        let mut header = [0u8; 4];
        tcp.read_exact(&mut header).await.unwrap();
        let length = usize::from(u16::from_be_bytes([header[2], header[3]]));
        let mut request = header.to_vec();
        request.resize(length, 0);
        tcp.read_exact(&mut request[4..]).await.unwrap();
        tcp.write_all(&reply).await.unwrap();
        let handshake = tokio::time::timeout(Duration::from_secs(5), acceptor.accept(tcp)).await;
        let tls_data = match handshake {
            Ok(Ok(mut tls)) => {
                let mut data = Vec::new();
                let _ =
                    tokio::time::timeout(Duration::from_secs(2), tls.read_to_end(&mut data)).await;
                Some(data)
            }
            _ => None,
        };
        Seen { request, tls_data }
    });
    (port, handle)
}

fn request(port: u16, pin: String, expect_nla: bool) -> ConnectRequest {
    ConnectRequest {
        host: "127.0.0.1".into(),
        port,
        user: "alice-the-user".into(),
        domain: Some("CORP".into()),
        pin,
        expect_nla,
        width: 1024,
        height: 768,
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[tokio::test]
async fn a_probe_reports_the_certificate_and_the_selected_security() {
    let server = identity();
    let (port, seen) = fake_server(confirm(HYBRID), &server).await;
    let cert = probe("127.0.0.1", port).await.unwrap();
    assert_eq!(cert.fingerprint, crate::tls::fingerprint(&server.cert));
    assert_eq!(cert.security, Security::Nla);
    let seen = seen.await.unwrap();
    assert!(seen.tls_data.is_none());
    // No routing cookie at all in a probe.
    assert!(!contains(&seen.request, b"Cookie"));
}

#[tokio::test]
async fn a_changed_certificate_ends_the_connect_before_any_credential() {
    let server = identity();
    let other_pin = crate::tls::fingerprint(&identity().cert);
    let (port, seen) = fake_server(confirm(HYBRID), &server).await;
    let password = Zeroizing::new("correct horse".to_owned());
    let result = connect(&request(port, other_pin, true), password).await;
    assert!(matches!(result, Err(EndCode::CertChanged)));
    let seen = seen.await.unwrap();
    assert!(
        seen.tls_data.is_none(),
        "the TLS handshake must not complete"
    );
    // The cleartext request carries neither the user nor a cookie.
    assert!(!contains(&seen.request, b"alice-the-user"));
    assert!(!contains(&seen.request, b"mstshash"));
}

#[tokio::test]
async fn tls_only_for_a_host_trusted_with_nla_is_a_downgrade() {
    let server = identity();
    let pin = crate::tls::fingerprint(&server.cert);
    let (port, seen) = fake_server(confirm(SSL), &server).await;
    let password = Zeroizing::new("correct horse".to_owned());
    let result = connect(&request(port, pin, true), password).await;
    assert!(matches!(result, Err(EndCode::Downgrade)));
    assert!(seen.await.unwrap().tls_data.is_none());
}

#[tokio::test]
async fn a_host_trusted_with_nla_is_not_offered_tls_only() {
    let server = identity();
    let pin = crate::tls::fingerprint(&server.cert);
    let (port, seen) = fake_server(refusal(1), &server).await;
    let password = Zeroizing::new("correct horse".to_owned());
    let result = connect(&request(port, pin, true), password).await;
    // SSL_REQUIRED_BY_SERVER: the server would only do TLS.
    assert!(matches!(result, Err(EndCode::Downgrade)));
    let seen = seen.await.unwrap();
    // requestedProtocols is the last u32 of the request: HYBRID | HYBRID_EX.
    let requested = &seen.request[seen.request.len() - 4..];
    assert_eq!(u32::from_le_bytes(requested.try_into().unwrap()), 0x0A);
}

#[tokio::test]
async fn a_server_with_only_standard_rdp_security_is_refused() {
    let server = identity();
    let (port, _seen) = fake_server(refusal(SSL_NOT_ALLOWED_BY_SERVER), &server).await;
    assert!(matches!(
        probe("127.0.0.1", port).await,
        Err(EndCode::LegacySecurityOnly)
    ));
}

/// Connects to a fake server answering with `reply` and returns the end code;
/// asserts that no TLS handshake, and so no credential, went out.
async fn connect_end(reply: Vec<u8>, expect_nla: bool) -> EndCode {
    let server = identity();
    let pin = crate::tls::fingerprint(&server.cert);
    let (port, seen) = fake_server(reply, &server).await;
    let password = Zeroizing::new("correct horse".to_owned());
    let code = match connect(&request(port, pin, expect_nla), password).await {
        Ok(_) => panic!("the connect must be refused"),
        Err(code) => code,
    };
    assert!(seen.await.unwrap().tls_data.is_none());
    code
}

#[tokio::test]
async fn standard_rdp_security_selected_in_a_response_is_legacy_only() {
    assert_eq!(
        connect_end(confirm(PROTOCOL_RDP), false).await,
        EndCode::LegacySecurityOnly
    );
}

#[tokio::test]
async fn a_confirm_without_negotiation_data_is_legacy_only() {
    assert_eq!(
        connect_end(bare_confirm(), false).await,
        EndCode::LegacySecurityOnly
    );
}

#[tokio::test]
async fn a_probe_of_a_server_without_negotiation_data_is_legacy_only() {
    let server = identity();
    let (port, seen) = fake_server(bare_confirm(), &server).await;
    assert!(matches!(
        probe("127.0.0.1", port).await,
        Err(EndCode::LegacySecurityOnly)
    ));
    assert!(seen.await.unwrap().tls_data.is_none());
}

#[tokio::test]
async fn standard_rdp_security_for_a_host_trusted_with_nla_is_a_downgrade() {
    assert_eq!(
        connect_end(confirm(PROTOCOL_RDP), true).await,
        EndCode::Downgrade
    );
}

#[tokio::test]
async fn a_confirm_without_negotiation_data_for_a_host_trusted_with_nla_is_a_downgrade() {
    assert_eq!(connect_end(bare_confirm(), true).await, EndCode::Downgrade);
}

#[tokio::test]
async fn only_standard_rdp_security_for_a_host_trusted_with_nla_is_a_downgrade() {
    assert_eq!(
        connect_end(refusal(SSL_NOT_ALLOWED_BY_SERVER), true).await,
        EndCode::Downgrade
    );
}

#[tokio::test]
async fn bytes_ahead_of_the_tls_handshake_are_refused() {
    let server = identity();
    let mut reply = confirm(HYBRID);
    reply.extend_from_slice(b"\x16\x03\x01junk");
    let (port, seen) = fake_server(reply, &server).await;
    assert!(matches!(
        probe("127.0.0.1", port).await,
        Err(EndCode::Protocol)
    ));
    assert!(seen.await.unwrap().tls_data.is_none());
}

#[tokio::test]
async fn an_oversized_desktop_is_refused_before_connecting() {
    let mut oversized = request(9, crate::tls::fingerprint(b"x"), false);
    oversized.width = 8193;
    let password = Zeroizing::new(String::new());
    assert!(matches!(
        connect(&oversized, password).await,
        Err(EndCode::TooLarge)
    ));
}

#[test]
fn only_tls_and_credssp_are_accepted_selections() {
    assert_eq!(security_of(SecurityProtocol::SSL), Ok(Security::Tls));
    assert_eq!(security_of(SecurityProtocol::HYBRID), Ok(Security::Nla));
    assert_eq!(security_of(SecurityProtocol::HYBRID_EX), Ok(Security::Nla));
    assert_eq!(
        security_of(SecurityProtocol::empty()),
        Err(EndCode::LegacySecurityOnly)
    );
    assert_eq!(
        security_of(SecurityProtocol::RDSAAD),
        Err(EndCode::Protocol)
    );
}

#[test]
fn anything_weaker_than_nla_is_a_downgrade_for_a_host_trusted_with_nla() {
    let rdp = SecurityProtocol::empty();
    assert_eq!(selection_refusal(SecurityProtocol::HYBRID, true), None);
    assert_eq!(
        selection_refusal(SecurityProtocol::SSL, true),
        Some(EndCode::Downgrade)
    );
    assert_eq!(selection_refusal(rdp, true), Some(EndCode::Downgrade));
    assert_eq!(
        selection_refusal(SecurityProtocol::RDSAAD, true),
        Some(EndCode::Downgrade)
    );
    assert_eq!(selection_refusal(SecurityProtocol::HYBRID, false), None);
    assert_eq!(selection_refusal(SecurityProtocol::SSL, false), None);
    assert_eq!(
        selection_refusal(rdp, false),
        Some(EndCode::LegacySecurityOnly)
    );
}

#[test]
fn only_a_decoded_response_is_judged_before_the_connector() {
    assert_eq!(
        confirm_refusal(&confirm(PROTOCOL_RDP), false),
        Some(EndCode::LegacySecurityOnly)
    );
    assert_eq!(
        confirm_refusal(&bare_confirm(), false),
        Some(EndCode::LegacySecurityOnly)
    );
    assert_eq!(confirm_refusal(&confirm(HYBRID), true), None);
    // A failure and a frame that does not decode are the connector's to judge.
    assert_eq!(
        confirm_refusal(&refusal(SSL_NOT_ALLOWED_BY_SERVER), true),
        None
    );
    assert_eq!(confirm_refusal(&[0x03, 0x00], false), None);
}
