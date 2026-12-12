//! Answers to the `hub.*` methods (`docs/API.md` §13).
//!
//! Read methods are open to whoever may use the socket; write methods are
//! refused with code 7 unless they carry the per-host secret, before any
//! of their params is acted on. On the hub service (ADR-057) only the
//! agent's user may use the socket, and the agent has checked the secret
//! already; the hub checks it again here.

use std::io;
use std::sync::atomic::AtomicBool;

use senvakara_monitor_core::protocol::{
    to_payload, ErrorCode, ErrorReply, Frame, HubRequest, Kind, Role, SignalList, MAX_FRAME_LEN,
    MIN_FRAME_LEN,
};
use serde::Serialize;

use super::{errors, uptime, Hub};

/// Answers one hub request. CHUNKs of a streamed answer go through `send`;
/// the last frame (RESPONSE, ERROR or END) is returned for the caller to
/// send.
///
/// Fails only when `send` fails, that is when the peer is gone.
pub fn answer(
    hub: Option<&Hub>,
    id: u32,
    request: HubRequest,
    cancel: &AtomicBool,
    send: &mut dyn FnMut(&Frame) -> io::Result<()>,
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
        HubRequest::Status => hub.status().and_then(|list| response(id, &list)),
        HubRequest::ResultsRead(params) => {
            return uptime::stream_results(hub, id, &params, cancel, send);
        }
        HubRequest::Incidents(query) => hub.incidents(&query).and_then(|page| response(id, &page)),
        HubRequest::Availability(query) => hub
            .availability(&query)
            .and_then(|answer| response(id, &answer)),
        HubRequest::MaintenancePut(params) => hub
            .put_maintenance(&params.windows)
            .and_then(|list| response(id, &list)),
        HubRequest::MaintenanceGet => hub.maintenance_list().and_then(|list| response(id, &list)),
        HubRequest::Signals => signals(hub).and_then(|list| response(id, &list)),
        HubRequest::ProjectsCreate(params) => hub
            .create_project(&params.name)
            .and_then(|parts| response(id, &parts)),
        HubRequest::ProjectsList => hub.projects_list().and_then(|list| response(id, &list)),
        HubRequest::ProjectsDelete(params) => hub
            .delete_project(params.project_id)
            .and_then(|list| response(id, &list)),
        HubRequest::ProjectsKeyAdd(params) => hub
            .add_key(params.project_id)
            .and_then(|parts| response(id, &parts)),
        HubRequest::ProjectsKeyRemove(params) => hub
            .remove_key(params.project_id, &params.public_key)
            .and_then(|list| response(id, &list)),
        HubRequest::IssuesList(query) => {
            return errors::stream_issues(hub, id, &query, cancel, send);
        }
        HubRequest::IssuesGet(query) => hub
            .issue_detail(&query)
            .and_then(|detail| response(id, &detail)),
        HubRequest::EventsGet(query) => hub
            .event_full(query.id)
            .and_then(|event| response(id, &event)),
        HubRequest::IssuesSetState(params) => hub
            .set_issue_state(params.issue_id, params.action)
            .and_then(|row| response(id, &row)),
        HubRequest::SourceMapsToken(params) => hub
            .issue_upload_token(params.project_id)
            .and_then(|token| response(id, &token)),
        HubRequest::SourceMapsList(query) => hub
            .source_maps(query.project_id, query.release.as_deref())
            .and_then(|list| response(id, &list)),
        HubRequest::SourceMapsDelete(params) => hub
            .delete_source_maps(params.project_id, &params.release)
            .and_then(|list| response(id, &list)),
        HubRequest::NoticesSince(query) => hub
            .notices_since(&query)
            .and_then(|page| response(id, &page)),
    };
    Ok(last.unwrap_or_else(|reply| reply.to_frame(id)))
}

/// The signals of every hub role that is on.
fn signals(hub: &Hub) -> Result<SignalList, ErrorReply> {
    let mut list = SignalList {
        signals: Vec::new(),
    };
    if hub.has(Role::HubUptime) {
        hub.uptime_signals(&mut list)?;
    }
    if hub.has(Role::HubErrors) {
        hub.error_signals(&mut list)?;
    }
    Ok(list)
}

/// Why the request may not run: its role is off, or a write request
/// lacks the secret.
fn refuse(hub: &Hub, request: &HubRequest) -> Option<ErrorReply> {
    if let Some(role) = role_of(request).filter(|role| !hub.has(*role)) {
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

/// The role a request needs; `None` when any hub role will do.
fn role_of(request: &HubRequest) -> Option<Role> {
    match request {
        HubRequest::ChecksPut(_)
        | HubRequest::ChecksGet
        | HubRequest::Status
        | HubRequest::ResultsRead(_)
        | HubRequest::Incidents(_)
        | HubRequest::Availability(_)
        | HubRequest::MaintenancePut(_)
        | HubRequest::MaintenanceGet => Some(Role::HubUptime),
        HubRequest::ProjectsCreate(_)
        | HubRequest::ProjectsList
        | HubRequest::ProjectsDelete(_)
        | HubRequest::ProjectsKeyAdd(_)
        | HubRequest::ProjectsKeyRemove(_)
        | HubRequest::IssuesList(_)
        | HubRequest::IssuesGet(_)
        | HubRequest::EventsGet(_)
        | HubRequest::IssuesSetState(_)
        | HubRequest::SourceMapsToken(_)
        | HubRequest::SourceMapsList(_)
        | HubRequest::SourceMapsDelete(_) => Some(Role::HubErrors),
        HubRequest::Signals | HubRequest::NoticesSince(_) => None,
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
pub(crate) mod tests;
