//! The seam between the client's rules and the network: one HTTP exchange,
//! and the real ureq transport behind it.

use crate::wire::{self, Method, Response};
use crate::Error;
use std::time::Duration;

const USER_AGENT: &str = concat!("senvakara/", env!("CARGO_PKG_VERSION"));
/// Budget for one call, from DNS lookup to the last body byte.
const TIMEOUT: Duration = Duration::from_secs(15);

/// One HTTP exchange.
pub(super) trait Transport: Send + Sync {
    /// Sends `request`. A 4xx or 5xx status is a response, not an error.
    fn send(&self, request: &HttpRequest<'_>) -> Result<Response, Error>;
}

/// A request ready to send. No `Debug`: the headers hold the token and the
/// body may hold a device code or a refresh token.
pub(super) struct HttpRequest<'a> {
    pub(super) method: Method,
    pub(super) url: &'a str,
    pub(super) headers: Vec<(&'static str, String)>,
    pub(super) body: Option<&'a str>,
    /// Largest response body accepted, in bytes.
    pub(super) max_body: usize,
}

/// The real transport: https only, no redirects, 15 s budget, bodies up to
/// the request's limit.
pub(super) struct UreqTransport {
    agent: ureq::Agent,
}

impl UreqTransport {
    pub(super) fn new() -> UreqTransport {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(TIMEOUT))
            .user_agent(USER_AGENT)
            .build();
        UreqTransport {
            agent: config.new_agent(),
        }
    }
}

impl Transport for UreqTransport {
    fn send(&self, request: &HttpRequest<'_>) -> Result<Response, Error> {
        let result = match request.method {
            Method::Get => with_headers(self.agent.get(request.url), request).call(),
            Method::Post => with_headers(self.agent.post(request.url), request)
                .send(request.body.unwrap_or_default()),
        };
        let mut response = result.map_err(network_error)?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter(|(name, _)| wire::WANTED_HEADERS.contains(&name.as_str()))
            .filter_map(|(name, value)| {
                Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
            })
            .collect();
        let limit = u64::try_from(request.max_body).unwrap_or(u64::MAX);
        let body = match response.body_mut().with_config().limit(limit).read_to_vec() {
            Ok(body) => body,
            Err(ureq::Error::BodyExceedsLimit(_)) => {
                return Err(wire::too_large(status, request.max_body))
            }
            Err(error) => return Err(network_error(error)),
        };
        Ok(Response {
            status,
            headers,
            body,
        })
    }
}

fn with_headers<B>(
    mut builder: ureq::RequestBuilder<B>,
    request: &HttpRequest<'_>,
) -> ureq::RequestBuilder<B> {
    for (name, value) in &request.headers {
        builder = builder.header(*name, value.as_str());
    }
    builder
}

/// ureq's text names the failure and at most the URL, which holds no secret;
/// the request, its headers and its body are never formatted. The client
/// blanks every secret in play out of each error as well.
fn network_error(error: ureq::Error) -> Error {
    match error {
        ureq::Error::Timeout(_) => Error::Network("no answer within 15 seconds".into()),
        other => Error::Network(wire::one_line(&other.to_string())),
    }
}
