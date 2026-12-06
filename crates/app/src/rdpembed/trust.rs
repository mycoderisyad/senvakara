//! Trust on first use for the embedded client: probe the certificate a host
//! presents (no credential involved), pin the one the user accepted, read
//! the pin back, forget it. A pin is never replaced by a different
//! certificate unless the caller names the pin being replaced, which only a
//! user who saw both may do.

use super::helper::{self, locate_helper};
use super::ipc::{self, HelperMessage};
use super::{CertInfo, RdpEnd};
use crate::logging;
use crate::state::{db_err, AppState, CmdResult};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_storage::{is_rdp_fingerprint, Db, RdpEndpoint, RdpSecurity};
use serde::Serialize;
use std::io::{Read, Write};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// How long a probe may take in all. The helper gives up after 8 s itself.
const PROBE_LIMIT: Duration = Duration::from_secs(15);
/// How long a helper that answered may take to exit before it is killed.
const EXIT_WAIT: Duration = Duration::from_secs(1);

/// What the UI may know about a host's embedded-client trust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RdpTrust {
    /// The accepted certificate fingerprint; `None` until one is accepted.
    pub fingerprint: Option<String>,
    pub security: Option<RdpSecurity>,
    /// Whether a password for the embedded client is saved. The password is
    /// never read back for the UI.
    pub has_saved_password: bool,
}

pub(super) fn refused(code: ErrorCode, message: &str) -> RdpEnd {
    RdpEnd::Refused(CoreError::new(code, message))
}

/// The Remote Desktop settings of `host_id`.
pub(super) fn endpoint(db: &Db, host_id: &str) -> Result<RdpEndpoint, RdpEnd> {
    db.get_host(host_id)
        .map_err(|error| RdpEnd::Refused(db_err("remote desktop", error)))?
        .rdp
        .ok_or_else(|| {
            refused(
                ErrorCode::UnsupportedCapability,
                "this host is not a remote desktop host",
            )
        })
}

fn view(rdp: &RdpEndpoint) -> RdpTrust {
    RdpTrust {
        fingerprint: rdp.cert_fingerprint.clone(),
        security: rdp.cert_security,
        has_saved_password: rdp.password_ref.is_some(),
    }
}

/// The address as the helper wants it: an IPv6 address without brackets.
pub(super) fn helper_address(address: &str) -> &str {
    let address = address.trim();
    address
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(address)
}

pub(crate) fn trust_view(state: &AppState, host_id: &str) -> CmdResult<RdpTrust> {
    let db = state.db.lock().unwrap();
    match endpoint(&db, host_id) {
        Ok(rdp) => Ok(view(&rdp)),
        Err(RdpEnd::Refused(error)) => Err(error),
        Err(other) => Err(CoreError::internal(other.message())),
    }
}

/// Read the certificate `host:port` presents. Sends no credential.
/// Blocking, up to 15 s: run it off the UI thread. Fails with the helper's
/// end reason, [`RdpEnd::HelperMissing`] or [`RdpEnd::HelperFailed`].
pub fn probe(host: &str, port: u16) -> Result<CertInfo, RdpEnd> {
    let frame = ipc::probe_frame(helper_address(host), port)
        .map_err(|reason| refused(ErrorCode::InvalidInput, reason))?;
    let path = locate_helper()?;
    let mut helper = helper::spawn(&path, PROBE_LIMIT)?;
    let result = probe_over(&mut helper.stdout, &mut helper.stdin, &frame);
    helper.stop.stop(EXIT_WAIT);
    match result {
        Err(RdpEnd::HelperFailed) if helper.watch.timed_out.load(Ordering::Acquire) => {
            Err(RdpEnd::Timeout)
        }
        other => other,
    }
}

/// One probe over the helper's pipes: send `frame`, expect exactly one Cert
/// or Ended.
fn probe_over(
    input: &mut impl Read,
    output: &mut impl Write,
    frame: &[u8],
) -> Result<CertInfo, RdpEnd> {
    output
        .write_all(frame)
        .and_then(|()| output.flush())
        .map_err(|_| RdpEnd::HelperFailed)?;
    match ipc::read_message(input) {
        Ok(Some(HelperMessage::Cert(cert))) => Ok(cert),
        Ok(Some(HelperMessage::Ended(end))) => Err(end),
        Ok(Some(_)) | Ok(None) => Err(RdpEnd::HelperFailed),
        Err(error) => {
            logging::warn(&format!("remote desktop helper: probe: {error}"));
            Err(RdpEnd::HelperFailed)
        }
    }
}

/// [`probe`] the address and port saved for `host_id`. Blocking.
pub(crate) fn probe_host(state: &AppState, host_id: &str) -> Result<CertInfo, RdpEnd> {
    let rdp = endpoint(&state.db.lock().unwrap(), host_id)?;
    let result = probe(&rdp.address, rdp.port);
    match &result {
        Ok(cert) => logging::info(&format!(
            "remote desktop host {host_id} presents {} ({})",
            cert.fingerprint,
            cert.security.as_str()
        )),
        Err(end) => logging::info(&format!("remote desktop probe of host {host_id}: {end:?}")),
    }
    result
}

/// The pinning rule. With nothing pinned the certificate is pinned. The same
/// certificate may move from TLS to NLA; NLA to TLS is a
/// [`RdpEnd::Downgrade`]. Another certificate is [`RdpEnd::CertChanged`].
/// Either is allowed only when `replacing` names the pin now stored.
fn pin(
    db: &Db,
    host_id: &str,
    cert: &CertInfo,
    replacing: Option<&str>,
) -> Result<RdpEndpoint, RdpEnd> {
    if !is_rdp_fingerprint(&cert.fingerprint) {
        return Err(refused(
            ErrorCode::InvalidInput,
            "the certificate fingerprint is malformed",
        ));
    }
    let rdp = endpoint(db, host_id)?;
    let stored = rdp.cert_fingerprint.as_deref();
    let named = stored.is_some() && replacing == stored;
    match stored {
        None => {}
        Some(pinned) if pinned == cert.fingerprint => {
            let weaker =
                rdp.cert_security == Some(RdpSecurity::Nla) && cert.security == RdpSecurity::Tls;
            if weaker && !named {
                return Err(RdpEnd::Downgrade);
            }
        }
        Some(_) if named => {}
        Some(_) => return Err(RdpEnd::CertChanged),
    }
    let written = db
        .pin_rdp_cert(host_id, stored, &cert.fingerprint, cert.security)
        .map_err(|error| RdpEnd::Refused(db_err("remote desktop certificate", error)))?;
    if !written {
        // Another caller pinned something in between.
        return Err(RdpEnd::CertChanged);
    }
    endpoint(db, host_id)
}

pub(crate) fn trust_cert(
    state: &AppState,
    host_id: &str,
    cert: &CertInfo,
    replacing: Option<&str>,
) -> Result<RdpTrust, RdpEnd> {
    let rdp = pin(&state.db.lock().unwrap(), host_id, cert, replacing)?;
    logging::info(&format!(
        "remote desktop certificate {} ({}) trusted for host {host_id}",
        cert.fingerprint,
        cert.security.as_str()
    ));
    Ok(view(&rdp))
}

pub(crate) fn forget_cert(state: &AppState, host_id: &str) -> CmdResult<RdpTrust> {
    let db = state.db.lock().unwrap();
    db.clear_rdp_cert(host_id)
        .map_err(|error| db_err("remote desktop certificate", error))?;
    logging::info(&format!(
        "remote desktop certificate forgotten for host {host_id}"
    ));
    let rdp = db
        .get_host(host_id)
        .map_err(|error| db_err("remote desktop certificate", error))?
        .rdp;
    rdp.map(|rdp| view(&rdp))
        .ok_or_else(|| CoreError::new(ErrorCode::InvalidInput, "host is not a remote desktop host"))
}

#[cfg(test)]
mod tests;
