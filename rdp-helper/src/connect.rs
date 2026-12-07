//! The RDP connection sequence, in the only order the helper allows:
//!
//! 1. TCP connect.
//! 2. X.224 negotiation with an empty user name, so no `mstshash` cookie
//!    carries the user in clear text. Standard RDP Security is never offered;
//!    a server that selects anything but TLS or CredSSP is refused, and so is
//!    TLS only when the host was trusted with NLA.
//! 3. The pre-TLS buffer must be empty: bytes the server sent ahead of the TLS
//!    handshake are refused rather than fed into it.
//! 4. TLS with the pinned certificate ([`crate::tls`]).
//! 5. Only now the real user name and password go into the connector, and
//!    CredSSP (when the server selected it) and the rest of the sequence run
//!    with a network client that refuses every Kerberos KDC request, so the
//!    helper opens no other connection. A server redirection is refused.

use std::io;
use std::time::Duration;

use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::{
    BitmapConfig, ClientConnector, ClientConnectorState, ConnectionOutcome, ConnectionResult,
    ConnectorError, ConnectorErrorExt, ConnectorErrorKind, ConnectorResult, Credentials,
    DesktopSize, Sequence, ServerName,
};
use ironrdp_pdu::nego::{ConnectionConfirm, FailureCode, SecurityProtocol};
use ironrdp_pdu::rdp::capability_sets::{
    client_codecs_capabilities, MajorPlatformType, RailSupportLevel,
};
use ironrdp_pdu::rdp::client_info::PerformanceFlags;
use ironrdp_pdu::x224::X224;
use ironrdp_pdu::{gcc, WriteBuf};
use ironrdp_tokio::{FramedWrite, NetworkClient, ShouldUpgrade, TokioFramed};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_rustls::client::TlsStream;
use zeroize::Zeroizing;

use crate::ipc::{CertInfo, ConnectRequest, EndCode, Security};
use crate::limits;
use crate::tls::{self, TlsFailure};

/// The established session stream.
pub type Stream = TlsStream<TcpStream>;

/// The client name the server sees; never the PC's real name.
const CLIENT_NAME: &str = "senvakara";
/// US English keyboard layout.
const KEYBOARD_LAYOUT: u32 = 0x409;

/// A session ready for the active stage.
pub struct Established {
    pub framed: TokioFramed<Stream>,
    pub result: ConnectionResult,
    pub security: Security,
    /// The configuration for a deactivation-reactivation sequence. It holds
    /// the user name but never the password.
    pub reactivation_config: ironrdp_connector::Config,
}

/// Fetches the certificate of `host` without credentials and without
/// completing the TLS handshake.
pub async fn probe(host: &str, port: u16) -> Result<CertInfo, EndCode> {
    let deadline = Instant::now() + limits::PROBE;
    let tcp = tcp_connect(host, port, deadline).await?;
    let job = async {
        let (tcp, _connector, _upgrade, security) = negotiate(tcp, None).await?;
        match tls::upgrade(tcp, host, None).await {
            Err(TlsFailure::Probed(der)) => {
                let summary = tls::summarize(&der).ok_or(EndCode::Protocol)?;
                Ok(CertInfo {
                    fingerprint: summary.fingerprint,
                    subject: summary.subject,
                    issuer: summary.issuer,
                    not_after: summary.not_after,
                    security,
                })
            }
            _ => Err(EndCode::Protocol),
        }
    };
    tokio::time::timeout_at(deadline, job)
        .await
        .map_err(|_| EndCode::Timeout)?
}

/// Opens a session. `password` is moved into the connector only after the
/// certificate pin was checked inside the TLS handshake, and is dropped when
/// this function returns.
pub async fn connect(
    request: &ConnectRequest,
    mut password: Zeroizing<String>,
) -> Result<Established, EndCode> {
    if !limits::desktop_fits(request.width, request.height) {
        return Err(EndCode::TooLarge);
    }
    let host = request.host.as_str();
    let tcp = tcp_connect(host, request.port, Instant::now() + limits::TCP_CONNECT).await?;

    let pre_tls = async {
        let (tcp, connector, upgrade, security) = negotiate(tcp, Some(request)).await?;
        let (tls, leaf) = match tls::upgrade(tcp, host, Some(&request.pin)).await {
            Ok(done) => done,
            Err(TlsFailure::Changed) => return Err(EndCode::CertChanged),
            Err(TlsFailure::Probed(_)) => return Err(EndCode::NotTrusted),
            Err(TlsFailure::Handshake(error)) => return Err(io_end(&error, EndCode::Protocol)),
        };
        Ok((tls, leaf, connector, upgrade, security))
    };
    let (tls, leaf, mut connector, upgrade, security) =
        within(limits::NEGOTIATE, pre_tls).await??;
    let public_key = tls::summarize(&leaf).ok_or(EndCode::Protocol)?.public_key;

    // The pin held: now, and not before, the connector gets the credentials.
    let upgraded = ironrdp_tokio::mark_as_upgraded(upgrade, &mut connector);
    connector.config.credentials = Credentials::UsernamePassword {
        username: request.user.clone(),
        password: std::mem::take(&mut *password),
    };
    connector.config.domain = request.domain.clone();
    drop(password);

    let mut framed = TokioFramed::new(tls);
    let mut network = NoNetwork;
    let finalize = ironrdp_tokio::connect_finalize(
        upgraded,
        connector,
        &mut framed,
        &mut network,
        ServerName::new(host),
        public_key,
        None,
    );
    let outcome = within(limits::FINALIZE, finalize)
        .await?
        .map_err(|error| connector_end(&error, Some(request)))?;
    let result = match outcome {
        ConnectionOutcome::Connected(result) => result,
        ConnectionOutcome::Redirected(_) => return Err(EndCode::Redirect),
    };
    let size = result.desktop_size;
    if !limits::desktop_fits(size.width, size.height) {
        return Err(EndCode::TooLarge);
    }
    Ok(Established {
        framed,
        result,
        security,
        reactivation_config: config(Some(request), request.user.clone()),
    })
}

/// What the negotiation leaves: the bare TCP stream, the connector waiting
/// for the security upgrade with its token, and the security selected.
type Negotiated = (TcpStream, ClientConnector, ShouldUpgrade, Security);

/// Runs the X.224 negotiation. `request` is `None` for a probe.
async fn negotiate(
    tcp: TcpStream,
    request: Option<&ConnectRequest>,
) -> Result<Negotiated, EndCode> {
    let client_addr = tcp.local_addr().map_err(|_| EndCode::Unreachable)?;
    let mut connector = ClientConnector::new(config(request, String::new()), client_addr);
    let mut framed = TokioFramed::new(tcp);
    let upgrade = begin(&mut framed, &mut connector, request).await?;
    let selected = match connector.state {
        ClientConnectorState::EnhancedSecurityUpgrade { selected_protocol } => selected_protocol,
        _ => return Err(EndCode::Protocol),
    };
    let security = security_of(selected)?;
    if security == Security::Tls && request.is_some_and(|r| r.expect_nla) {
        return Err(EndCode::Downgrade);
    }
    let (tcp, leftover) = framed.into_inner();
    if !leftover.is_empty() {
        return Err(EndCode::Protocol);
    }
    Ok((tcp, connector, upgrade, security))
}

/// Drives the connector up to the security upgrade, as
/// `ironrdp_tokio::connect_begin` does, but looks at the server's X.224
/// Connection Confirm before the connector does. IronRDP refuses a selected
/// protocol the helper did not offer with a bare text reason, which cannot
/// tell Standard RDP Security apart from any other answer.
async fn begin(
    framed: &mut TokioFramed<TcpStream>,
    connector: &mut ClientConnector,
    request: Option<&ConnectRequest>,
) -> Result<ShouldUpgrade, EndCode> {
    let expect_nla = request.is_some_and(|r| r.expect_nla);
    let mut buf = WriteBuf::new();
    while !connector.should_perform_security_upgrade() {
        buf.clear();
        let written = match connector.next_pdu_hint() {
            Some(hint) => {
                let pdu = framed
                    .read_by_hint(hint)
                    .await
                    .map_err(|error| io_end(&error, EndCode::Protocol))?;
                let confirm = matches!(
                    connector.state,
                    ClientConnectorState::ConnectionInitiationWaitConfirm { .. }
                );
                if let Some(code) = confirm.then(|| confirm_refusal(&pdu, expect_nla)).flatten() {
                    return Err(code);
                }
                connector.step(&pdu, framed.last_read_at(), &mut buf)
            }
            None => connector.step_no_input(&mut buf),
        }
        .map_err(|error| connector_end(&error, request))?;
        if let Some(size) = written.size() {
            framed
                .write_all(&buf[..size])
                .await
                .map_err(|error| io_end(&error, EndCode::Protocol))?;
        }
    }
    // The loop only ends once the connector waits for the upgrade.
    Ok(ironrdp_tokio::skip_connect_begin(connector))
}

/// The refusal of an X.224 Connection Confirm, if it must be refused. A
/// confirm without negotiation data decodes as a response selecting
/// PROTOCOL_RDP, which is what such a confirm means. A frame that does not
/// decode, and an RDP_NEG_FAILURE, are left to the connector.
fn confirm_refusal(pdu: &[u8], expect_nla: bool) -> Option<EndCode> {
    match ironrdp_pdu::decode::<X224<ConnectionConfirm>>(pdu) {
        Ok(X224(ConnectionConfirm::Response { protocol, .. })) => {
            selection_refusal(protocol, expect_nla)
        }
        _ => None,
    }
}

/// The refusal of a protocol the server selected. For a host trusted with NLA
/// anything but CredSSP is a downgrade, Standard RDP Security included.
fn selection_refusal(selected: SecurityProtocol, expect_nla: bool) -> Option<EndCode> {
    match security_of(selected) {
        Ok(Security::Nla) => None,
        _ if expect_nla => Some(EndCode::Downgrade),
        Ok(Security::Tls) => None,
        Err(code) => Some(code),
    }
}

/// The security a selected protocol means, or the refusal.
fn security_of(selected: SecurityProtocol) -> Result<Security, EndCode> {
    if selected.intersects(SecurityProtocol::HYBRID | SecurityProtocol::HYBRID_EX) {
        Ok(Security::Nla)
    } else if selected == SecurityProtocol::SSL {
        Ok(Security::Tls)
    } else if selected.is_standard_rdp_security() {
        Err(EndCode::LegacySecurityOnly)
    } else {
        Err(EndCode::Protocol)
    }
}

/// The connector configuration. `request` is `None` for a probe. The
/// password is always empty here; [`connect`] sets it after the pin check.
fn config(request: Option<&ConnectRequest>, username: String) -> ironrdp_connector::Config {
    // A host trusted with NLA is not even offered TLS only, so a server that
    // cannot do CredSSP fails the negotiation instead of downgrading.
    let expect_nla = request.is_some_and(|r| r.expect_nla);
    let (width, height) = request.map_or((1024, 768), |r| (r.width, r.height));
    ironrdp_connector::Config {
        desktop_size: DesktopSize { width, height },
        monitor_layout: None,
        desktop_scale_factor: 0,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        monitor_extended_layout: None,
        relative_mouse_input: false,
        enable_tls: !expect_nla,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        credentials: Credentials::UsernamePassword {
            username,
            password: String::new(),
        },
        domain: None,
        client_build: 0,
        client_name: CLIENT_NAME.to_owned(),
        keyboard_type: gcc::KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: KEYBOARD_LAYOUT,
        connection_type: gcc::ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig {
            lossy_compression: false,
            color_depth: 32,
            codecs: client_codecs_capabilities(&[]).unwrap_or_default(),
        }),
        dig_product_id: String::new(),
        client_dir: String::new(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        platform: MajorPlatformType::WINDOWS,
        hardware_id: None,
        // Never a cookie: the user name stays out of the cleartext request.
        request_data: None,
        autologon: true,
        enable_audio_playback: false,
        enable_audio_capture: false,
        performance_flags: PerformanceFlags::default(),
        license_cache: None,
        timezone_info: Default::default(),
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: true,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: false,
    }
}

/// Refuses every Kerberos KDC request, so CredSSP falls back to NTLM and the
/// helper opens no connection besides the RDP one.
struct NoNetwork;

impl NetworkClient for NoNetwork {
    async fn send(&mut self, _request: &NetworkRequest) -> ConnectorResult<Vec<u8>> {
        Err(ConnectorError::general("network requests are disabled"))
    }
}

/// The end code for a connector error. Only the error kind is inspected; its
/// text is never forwarded.
fn connector_end(error: &ConnectorError, request: Option<&ConnectRequest>) -> EndCode {
    let expect_nla = request.is_some_and(|r| r.expect_nla);
    match error.kind() {
        ConnectorErrorKind::Credssp(_) | ConnectorErrorKind::AccessDenied => EndCode::AuthFailed,
        // For a host trusted with NLA, a server that can only do less is a
        // downgrade, whatever it can do instead.
        ConnectorErrorKind::Negotiation(failure) => match failure.code() {
            FailureCode::SSL_NOT_ALLOWED_BY_SERVER | FailureCode::SSL_REQUIRED_BY_SERVER
                if expect_nla =>
            {
                EndCode::Downgrade
            }
            FailureCode::SSL_NOT_ALLOWED_BY_SERVER => EndCode::LegacySecurityOnly,
            _ => EndCode::Protocol,
        },
        // A selected protocol that was not offered never gets this far:
        // `confirm_refusal` decides it from the confirm itself.
        _ => match find_io(error) {
            Some(io_error) => io_end(io_error, EndCode::Protocol),
            None => EndCode::Protocol,
        },
    }
}

fn find_io<'a>(error: &'a (dyn std::error::Error + 'static)) -> Option<&'a io::Error> {
    let mut current = error.source();
    while let Some(source) = current {
        if let Some(io_error) = source.downcast_ref::<io::Error>() {
            return Some(io_error);
        }
        current = source.source();
    }
    None
}

/// The end code for an I/O error on the server connection.
pub fn io_end(error: &io::Error, otherwise: EndCode) -> EndCode {
    match error.kind() {
        io::ErrorKind::UnexpectedEof
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe => EndCode::ServerClosed,
        io::ErrorKind::TimedOut => EndCode::Timeout,
        _ => otherwise,
    }
}

/// TCP connect by `deadline`. A host that refuses, cannot be resolved or does
/// not answer in time is [`EndCode::Unreachable`].
async fn tcp_connect(host: &str, port: u16, deadline: Instant) -> Result<TcpStream, EndCode> {
    match tokio::time::timeout_at(deadline, TcpStream::connect((host, port))).await {
        Ok(Ok(tcp)) => Ok(tcp),
        _ => Err(EndCode::Unreachable),
    }
}

/// Runs `job` with a time limit; running out is [`EndCode::Timeout`].
async fn within<T>(
    limit: Duration,
    job: impl std::future::Future<Output = T>,
) -> Result<T, EndCode> {
    tokio::time::timeout(limit, job)
        .await
        .map_err(|_| EndCode::Timeout)
}

#[cfg(test)]
mod tests;
