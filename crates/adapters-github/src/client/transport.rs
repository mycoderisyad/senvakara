//! The seam between the client's rules and the network: one HTTP exchange,
//! and the real transport behind it, which hands every request to the
//! app's one HTTPS client in `senvakara-adapters-providers` (ADR-046).

use crate::endpoint::API_BASE;
use crate::wire::{self, Method, Response};
use crate::Error;
use senvakara_adapters_providers::https::{self, Host, HttpError, Https, Token};

/// The sign-in pages' scheme and host; their paths are checked there.
const SIGN_IN_BASE: &str = "https://github.com";

/// One HTTP exchange.
pub(super) trait Transport: Send + Sync {
    /// Sends `request`. A 4xx or 5xx status is a response, not an error.
    fn send(&self, request: &HttpRequest<'_>) -> Result<Response, Error>;
}

/// A request ready to send. No `Debug`: the token and the body may hold a
/// secret.
pub(super) struct HttpRequest<'a> {
    pub(super) method: Method,
    pub(super) url: &'a str,
    pub(super) headers: Vec<(&'static str, String)>,
    pub(super) body: Option<&'a str>,
    /// Sent as `Authorization: Bearer`, by the shared client only.
    pub(super) token: Option<&'a str>,
    /// Largest response body accepted, in bytes.
    pub(super) max_body: usize,
}

/// The real transport: the shared client (https only, no redirects, 15 s
/// budget, bodies up to the request's limit).
pub(super) struct SharedTransport {
    https: Https,
}

impl SharedTransport {
    pub(super) fn new() -> SharedTransport {
        SharedTransport {
            https: Https::new(),
        }
    }
}

impl Transport for SharedTransport {
    fn send(&self, request: &HttpRequest<'_>) -> Result<Response, Error> {
        let shared = shared_request(request).map_err(from_http)?;
        let token = match request.token {
            Some(text) => Some(Token::new(text.to_owned()).map_err(from_http)?),
            None => None,
        };
        let response = self
            .https
            .send(&shared, token.as_ref())
            .map_err(from_http)?;
        Ok(Response {
            status: response.status,
            headers: response
                .headers
                .into_iter()
                .filter(|(name, _)| wire::WANTED_HEADERS.contains(&name.as_str()))
                .collect(),
            body: response.body,
        })
    }
}

/// The same request for the shared client: the URL split into one of its
/// hosts and a path, which it checks again.
fn shared_request(request: &HttpRequest<'_>) -> Result<https::Request, HttpError> {
    let (host, path) = if let Some(path) = request.url.strip_prefix(API_BASE) {
        (Host::GitHubApi, path)
    } else if let Some(path) = request.url.strip_prefix(SIGN_IN_BASE) {
        (Host::GitHubSignIn, path)
    } else {
        return Err(HttpError::Refused(
            "This app only sends requests to api.github.com and to GitHub's sign-in pages.".into(),
        ));
    };
    let content_type = request
        .headers
        .iter()
        .find(|(name, _)| *name == "content-type")
        .map_or("application/json", |(_, value)| value.as_str());
    let mut shared = match (request.method, request.body) {
        (Method::Get, _) => https::Request::get(host, path)?,
        (Method::Post, body) => https::Request::post(
            host,
            path,
            content_type,
            body.unwrap_or_default().to_owned(),
        )?,
    };
    for (name, value) in &request.headers {
        if *name != "content-type" {
            shared = shared.header(name, value)?;
        }
    }
    Ok(shared.max_body(request.max_body))
}

/// The shared client's failures as this crate's errors, worded as before.
fn from_http(error: HttpError) -> Error {
    match error {
        HttpError::Refused(text) => Error::Invalid(text),
        HttpError::Timeout { .. } => Error::Network("no answer within 15 seconds".into()),
        HttpError::TooLarge { status, limit } => wire::too_large(status, limit),
        HttpError::Redirected { status } => Error::Unexpected {
            status,
            message: "GitHub answered with a redirect, which this app never follows".into(),
        },
        HttpError::Network(text) => Error::Network(wire::one_line(&text)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request<'a>(method: Method, url: &'a str, body: Option<&'a str>) -> HttpRequest<'a> {
        HttpRequest {
            method,
            url,
            headers: vec![
                ("accept", "application/json".to_owned()),
                (
                    "content-type",
                    "application/x-www-form-urlencoded".to_owned(),
                ),
            ],
            body,
            token: None,
            max_body: 4096,
        }
    }

    #[test]
    fn github_urls_become_requests_to_the_shared_clients_github_hosts() {
        let api =
            shared_request(&request(Method::Get, "https://api.github.com/user", None)).unwrap();
        assert_eq!((api.host(), api.path()), (Host::GitHubApi, "/user"));
        let sign_in = shared_request(&request(
            Method::Post,
            "https://github.com/login/device/code",
            Some("client_id=x"),
        ))
        .unwrap();
        assert_eq!(sign_in.host(), Host::GitHubSignIn);
        assert_eq!(sign_in.url(), "https://github.com/login/device/code");
    }

    #[test]
    fn any_other_url_is_refused_before_the_network() {
        for (method, url) in [
            (Method::Get, "https://evil.example/user"),
            (Method::Get, "https://api.github.com.evil.example/user"),
            (Method::Get, "https://api.github.com@evil.example/user"),
            (Method::Get, "https://github.com/login/device/code"),
            (Method::Post, "https://github.com/login/oauth/authorize"),
            (Method::Get, "http://api.github.com/user"),
        ] {
            assert!(
                matches!(
                    shared_request(&request(method, url, None)).map_err(from_http),
                    Err(Error::Invalid(_))
                ),
                "{url}"
            );
        }
    }

    #[test]
    fn shared_failures_keep_their_github_wording() {
        assert_eq!(
            from_http(HttpError::Timeout { secs: 15 }),
            Error::Network("no answer within 15 seconds".into())
        );
        assert!(from_http(HttpError::TooLarge {
            status: 200,
            limit: 1024 * 1024
        })
        .to_string()
        .contains("larger than 1 MiB"));
        assert!(matches!(
            from_http(HttpError::Redirected { status: 301 }),
            Error::Unexpected { status: 301, .. }
        ));
    }
}
