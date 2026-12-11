//! `/api/<project>/envelope/`: error envelopes from Sentry SDKs
//! (MON-IMPL-46).
//!
//! `envelope::check_head` decides on the head before any body byte is
//! read (path, method, preflight, rate per address, `Content-Length`,
//! encoding, the key of the header or the query); only then is `100
//! Continue` sent and the body read, up to `max_body` plus one byte, and
//! `envelope::finish` decides on it. Its answer goes back verbatim. Only
//! an accepted event reaches the issue store; a refusal stores nothing.

use std::io::BufReader;
use std::net::{IpAddr, TcpStream};

use senvakara_monitor_core::envelope::{check_head, finish, Answer, Decision, Head, Limits};

use super::http::{BodyKind, DeadlineReader, HttpError, Request};
use super::Intake;

/// The intake limits: half of `envelope::Limits::default()` for sizes,
/// to keep two workers inside the agent's memory budget; the rates are
/// the defaults (60 requests a minute per address, bursts of 30; 300
/// events a minute per key, bursts of 100).
pub(crate) fn limits() -> Limits {
    Limits {
        max_body: 512 * 1024,
        max_envelope: 1024 * 1024,
        max_event: 512 * 1024,
        ..Limits::default()
    }
}

pub(super) fn answer(
    intake: &Intake,
    request: &Request,
    client: IpAddr,
    reader: &mut BufReader<DeadlineReader<'_>>,
    out: &mut &TcpStream,
) -> Result<Answer, HttpError> {
    let limits = &intake.limits;
    let content_length = match request.body_kind()? {
        BodyKind::Length(length) => Some(length),
        BodyKind::Empty | BodyKind::Chunked => None,
    };
    let head = Head {
        method: &request.method,
        target: &request.target,
        client,
        x_sentry_auth: request.header("x-sentry-auth")?,
        content_encoding: request.header("content-encoding")?,
        content_length,
    };
    let keys = intake.keys();
    let checked = check_head(
        &head,
        &keys,
        limits,
        &mut intake.event_rate.lock().unwrap(),
        intake.rate_ms(),
    );
    let route = match checked {
        Ok(route) => route,
        Err(decision) => return Ok(decision.answer().clone()),
    };
    let body = super::read_body(request, reader, out, limits.max_body)?;
    let decision = finish(
        route,
        &head,
        &body,
        &keys,
        limits,
        &mut intake.event_rate.lock().unwrap(),
        intake.rate_ms(),
    );
    drop(body);
    match decision {
        Decision::Accept(accepted) => {
            let answer = accepted.answer.clone();
            intake.hub.ingest(*accepted);
            Ok(answer)
        }
        Decision::Preflight(answer) | Decision::Refuse { answer, .. } => Ok(answer),
    }
}

#[cfg(test)]
mod tests;
