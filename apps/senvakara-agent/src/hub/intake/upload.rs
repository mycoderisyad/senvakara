//! `/api/0/organizations/<org>/...`: source map uploads from the bundler
//! plugins through `sentry-cli` (MON-IMPL-50; contract in
//! `monitor-core::sourcemap::upload`).
//!
//! Decided on the head before any body byte is read: the route, the rate
//! per client address, the upload token (`Authorization: Bearer`), the
//! content type and coding, and `Content-Length` against the endpoint's
//! cap. Then the body is read, up to the cap plus one byte, with a longer
//! deadline than events get, since a request carries up to 8 MiB. The
//! organization in the path is checked for shape only; the token decides
//! the project. Answers are JSON; a refusal says why in `detail`.

use std::io::BufReader;
use std::net::{IpAddr, TcpStream};
use std::time::{Duration, Instant};

use senvakara_monitor_core::envelope::{Answer, Limits, RateVerdict};
use senvakara_monitor_core::sourcemap::upload::{
    bearer_token, boundary, parse_assemble_request, parse_chunk_upload, upload_route,
    ChunkUploadOptions, Endpoint, UploadError, MAX_ASSEMBLE_BODY, MAX_REQUEST_SIZE,
};

use super::http::{BodyKind, DeadlineReader, HttpError, Request};
use super::Intake;
use crate::hub::sourcemaps::ChunksRefused;

/// How long the body of one upload request may take to arrive.
const UPLOAD_DEADLINE: Duration = Duration::from_secs(120);
/// Bytes of a `Host` header used to build the chunk upload URL.
const MAX_HOST: usize = 255;

/// Per client address: 120 requests a minute, bursts of 60. A 32 MiB
/// bundle is 16 chunks in 4 requests plus a few polls.
fn limits() -> Limits {
    Limits {
        address_per_minute: 120,
        address_burst: 60,
        ..Limits::default()
    }
}

fn json(status: u16, body: String) -> Answer {
    Answer {
        status,
        headers: vec![("Content-Type", "application/json".to_owned())],
        body,
    }
}

fn refuse(status: u16, detail: &str) -> Answer {
    json(status, serde_json::json!({ "detail": detail }).to_string())
}

fn refused(error: UploadError) -> Answer {
    let status = match error {
        UploadError::TooLarge | UploadError::ChunkTooLarge | UploadError::BundleTooLarge => 413,
        _ => 400,
    };
    refuse(status, &error.to_string())
}

/// Whether `request` is for the upload endpoints, which share `/api/` with
/// envelopes.
pub(super) fn is_upload_path(path: &str) -> bool {
    path.starts_with("/api/0/organizations/")
}

pub(super) fn answer(
    intake: &Intake,
    request: &Request,
    client: IpAddr,
    reader: &mut BufReader<DeadlineReader<'_>>,
    out: &mut &TcpStream,
) -> Result<Answer, HttpError> {
    let Some(route) = upload_route(&request.method, &request.target) else {
        return Ok(super::http::plain(404, ""));
    };
    let verdict =
        intake
            .upload_rate
            .lock()
            .unwrap()
            .check_address(client, intake.rate_ms(), &limits());
    if let RateVerdict::RetryAfter(secs) = verdict {
        let mut answer = refuse(429, "too many upload requests from this address");
        answer.headers.push(("Retry-After", secs.to_string()));
        return Ok(answer);
    }
    let project = request
        .header("authorization")?
        .and_then(bearer_token)
        .and_then(|token| intake.hub.upload_project(token));
    let Some(project_id) = project else {
        return Ok(refuse(
            401,
            "an upload needs the project's upload token as a bearer token",
        ));
    };
    if request
        .header("content-encoding")?
        .is_some_and(|coding| !coding.eq_ignore_ascii_case("identity"))
    {
        return Ok(refuse(415, "the hub accepts uncompressed uploads only"));
    }
    match route.endpoint {
        Endpoint::ChunkUploadOptions => {
            let url = chunk_url(request, &route.org);
            Ok(json(200, ChunkUploadOptions::for_hub(&url).to_json()))
        }
        Endpoint::ChunkUpload => {
            let content_type = request.header("content-type")?.unwrap_or_default();
            if let Err(error) = boundary(content_type) {
                return Ok(refused(error));
            }
            let Some(body) = read(request, reader, out, MAX_REQUEST_SIZE)? else {
                return Ok(refused(UploadError::TooLarge));
            };
            let chunks = match parse_chunk_upload(content_type, &body) {
                Ok(chunks) => chunks,
                Err(error) => return Ok(refused(error)),
            };
            match intake.hub.put_chunks(project_id, &chunks) {
                Ok(()) => Ok(json(200, "{}".to_owned())),
                Err(ChunksRefused::Full) => {
                    let mut answer = refuse(503, "too many chunks wait for assembly");
                    answer.headers.push(("Retry-After", "60".to_owned()));
                    Ok(answer)
                }
                Err(ChunksRefused::Store) => Ok(refuse(500, "the hub could not store chunks")),
            }
        }
        Endpoint::Assemble => {
            let Some(body) = read(request, reader, out, MAX_ASSEMBLE_BODY)? else {
                return Ok(refused(UploadError::TooLarge));
            };
            match parse_assemble_request(&body) {
                Ok(assemble) => Ok(json(
                    200,
                    intake.hub.assemble(project_id, &assemble).to_json(),
                )),
                Err(error) => Ok(refused(error)),
            }
        }
    }
}

/// The body up to `cap` bytes, `None` when it is larger: refused on its
/// `Content-Length` before any of it is read.
fn read(
    request: &Request,
    reader: &mut BufReader<DeadlineReader<'_>>,
    out: &mut &TcpStream,
    cap: usize,
) -> Result<Option<Vec<u8>>, HttpError> {
    if let BodyKind::Length(length) = request.body_kind()? {
        if length > cap as u64 {
            return Ok(None);
        }
    }
    reader.get_mut().deadline = Instant::now() + UPLOAD_DEADLINE;
    let body = super::read_body(request, reader, out, cap)?;
    Ok((body.len() <= cap).then_some(body))
}

/// The absolute chunk upload URL as the client reached the hub: `https`
/// (the hub is always behind a TLS proxy) and the request's `Host`; the
/// path alone when the host is missing or not a plain host name.
fn chunk_url(request: &Request, org: &str) -> String {
    let path = format!("/api/0/organizations/{org}/chunk-upload/");
    let host = request.header("host").ok().flatten().filter(|host| {
        (1..=MAX_HOST).contains(&host.len())
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
    });
    match host {
        Some(host) => format!("https://{host}{path}"),
        None => path,
    }
}

#[cfg(test)]
mod tests;
