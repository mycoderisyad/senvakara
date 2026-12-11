//! Answers to the `hub.*` methods (`docs/API.md` §13).
//!
//! Read methods are open to whoever may use the socket; write methods are
//! refused with code 7 unless they carry the per-host secret, before any
//! of their params is acted on.

use std::io;
use std::sync::atomic::AtomicBool;

use senvakara_monitor_core::protocol::{
    to_payload, ErrorCode, ErrorReply, Frame, HubRequest, Kind, Role, MAX_FRAME_LEN, MIN_FRAME_LEN,
};
use serde::Serialize;

use super::Hub;

/// Answers one hub request. CHUNKs of a streamed answer go through `send`;
/// the last frame (RESPONSE, ERROR or END) is returned for the caller to
/// send.
///
/// Fails only when `send` fails, that is when the peer is gone.
pub fn answer(
    hub: Option<&Hub>,
    id: u32,
    request: HubRequest,
    _cancel: &AtomicBool,
    _send: &mut dyn FnMut(&Frame) -> io::Result<()>,
) -> io::Result<Frame> {
    let Some(hub) = hub else {
        let reply = ErrorReply::new(ErrorCode::UnknownMethod, "this agent has no hub role");
        return Ok(reply.to_frame(id));
    };
    if let Some(refusal) = refuse(hub, &request) {
        return Ok(refusal.to_frame(id));
    }
    let last = match request {
        HubRequest::ChecksPut(params) => hub
            .put_checks(params.version, &params.checks)
            .and_then(|list| response(id, &list)),
        HubRequest::ChecksGet => hub.checks_list().and_then(|list| response(id, &list)),
        other => Err(ErrorReply::new(
            ErrorCode::UnknownMethod,
            format!("{} is not in this build", other.method()),
        )),
    };
    Ok(last.unwrap_or_else(|reply| reply.to_frame(id)))
}

/// Why the request may not run: its role is off, or a write request
/// lacks the secret.
fn refuse(hub: &Hub, request: &HubRequest) -> Option<ErrorReply> {
    let role = role_of(request);
    if !hub.has(role) {
        return Some(ErrorReply::new(
            ErrorCode::UnknownMethod,
            format!("the {} role is off on this agent", role.name()),
        ));
    }
    let auth = request.auth()?;
    (!hub.secret.matches(&auth.secret)).then(|| {
        ErrorReply::new(
            ErrorCode::Unauthorized,
            "a write request needs the per-host secret",
        )
    })
}

fn role_of(request: &HubRequest) -> Role {
    match request {
        HubRequest::ChecksPut(_)
        | HubRequest::ChecksGet
        | HubRequest::Status
        | HubRequest::ResultsRead(_)
        | HubRequest::Incidents(_)
        | HubRequest::Availability(_)
        | HubRequest::MaintenancePut(_)
        | HubRequest::MaintenanceGet
        | HubRequest::Signals => Role::HubUptime,
    }
}

pub(super) fn response<T: Serialize>(id: u32, value: &T) -> Result<Frame, ErrorReply> {
    let payload = to_payload(value)
        .map_err(|error| ErrorReply::new(ErrorCode::Internal, error.to_string()))?;
    if payload.len() + MIN_FRAME_LEN as usize > MAX_FRAME_LEN as usize {
        return Err(ErrorReply::new(
            ErrorCode::Internal,
            "the answer is larger than one frame",
        ));
    }
    Ok(Frame::new(Kind::Response, id, payload))
}

#[cfg(test)]
mod tests;
