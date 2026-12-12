//! One exchange over ureq: the request written with its headers and the
//! token, the redirect check, and the body read within its limits.

use super::token::wipe;
use super::{HttpError, Method, ReadMode, Request, Response, Token, WANTED_HEADERS};
use crate::text::one_line;
use std::io::{self, Read};
use std::time::Duration;

/// Sends `request` to `url` and reads the answer. `timeout` is the agent's
/// budget; a stream read uses its own, shorter window.
pub(super) fn exchange(
    agent: &ureq::Agent,
    url: &str,
    request: &Request,
    token: Option<&Token>,
    timeout: Duration,
) -> Result<Response, HttpError> {
    let window = match request.read {
        ReadMode::Whole => None,
        ReadMode::Stream { window } => Some(window.min(timeout)),
    };
    let budget_secs = window.unwrap_or(timeout).as_secs().max(1);
    let mut authorization = token.map(|token| format!("Bearer {}", token.expose()));
    let result = match request.method {
        Method::Get => {
            let mut builder = with_headers(agent.get(url), request, authorization.as_deref());
            if window.is_some() {
                builder = builder.config().timeout_global(window).build();
            }
            builder.call()
        }
        Method::Post => {
            let mut builder = with_headers(agent.post(url), request, authorization.as_deref());
            if window.is_some() {
                builder = builder.config().timeout_global(window).build();
            }
            builder.send(request.body.as_deref().unwrap_or_default())
        }
    };
    if let Some(text) = authorization.as_mut() {
        wipe(text);
    }
    let mut response = result.map_err(|error| network_error(error, budget_secs))?;
    let status = response.status().as_u16();
    if (300..=399).contains(&status) && status != 304 {
        return Err(HttpError::Redirected { status });
    }
    let headers = response
        .headers()
        .iter()
        .filter(|(name, _)| WANTED_HEADERS.contains(&name.as_str()))
        .filter_map(|(name, value)| {
            Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
        })
        .collect();
    let body = response.body_mut();
    let (body, cut) = match window {
        None => (
            read_whole(body, status, request.max_body, budget_secs)?,
            false,
        ),
        Some(_) => read_stream(body, request.max_body, budget_secs)?,
    };
    Ok(Response {
        status,
        headers,
        body,
        cut,
    })
}

fn with_headers<B>(
    mut builder: ureq::RequestBuilder<B>,
    request: &Request,
    authorization: Option<&str>,
) -> ureq::RequestBuilder<B> {
    for (name, value) in &request.headers {
        builder = builder.header(*name, value.as_str());
    }
    if let Some(value) = authorization {
        builder = builder.header("authorization", value);
    }
    builder
}

/// The whole body, or [`HttpError::TooLarge`] past `limit` bytes.
fn read_whole(
    body: &mut ureq::Body,
    status: u16,
    limit: usize,
    budget_secs: u64,
) -> Result<Vec<u8>, HttpError> {
    let cap = u64::try_from(limit).unwrap_or(u64::MAX);
    match body.with_config().limit(cap).read_to_vec() {
        Ok(bytes) => Ok(bytes),
        Err(ureq::Error::BodyExceedsLimit(_)) => Err(HttpError::TooLarge { status, limit }),
        Err(error) => Err(network_error(error, budget_secs)),
    }
}

/// What arrives before the window closes or `limit` bytes are read, cut back
/// to the last whole line when either limit ended the read.
fn read_stream(
    body: &mut ureq::Body,
    limit: usize,
    budget_secs: u64,
) -> Result<(Vec<u8>, bool), HttpError> {
    let mut reader = body.as_reader();
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut cut = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                bytes.extend_from_slice(&chunk[..read]);
                if bytes.len() > limit {
                    cut = true;
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                cut = true;
                break;
            }
            Err(error) => match ureq::Error::from(error) {
                ureq::Error::Timeout(_) => {
                    cut = true;
                    break;
                }
                other => return Err(network_error(other, budget_secs)),
            },
        }
    }
    if cut {
        bytes.truncate(limit);
        let end = bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |at| at + 1);
        bytes.truncate(end);
    }
    Ok((bytes, cut))
}

/// ureq's text names the failure and at most the URL, which holds no secret;
/// the request, its headers and its body are never formatted.
fn network_error(error: ureq::Error, budget_secs: u64) -> HttpError {
    match error {
        ureq::Error::Timeout(_) => HttpError::Timeout { secs: budget_secs },
        ureq::Error::RequireHttpsOnly(_) => {
            HttpError::Refused("This app only sends requests over https.".into())
        }
        other => HttpError::Network(one_line(&other.to_string())),
    }
}
