//! The app's one HTTPS client (ADR-032, amended by ADR-046): the only code
//! that builds and sends an HTTPS request. Its rules hold for every caller:
//!
//! - the host is a [`Host`], a closed list, and the path is checked, so a
//!   request to any other host cannot be built;
//! - https only, with rustls and the bundled Mozilla roots;
//! - redirects are never followed: a 3xx other than 304 is an error;
//! - one time budget per call ([`TIMEOUT`]) and a body cap per request
//!   ([`DEFAULT_MAX_BODY`], at most [`MAX_BODY_CEILING`]); either one
//!   ends the call with an error, never with a cut answer, unless the
//!   request asked for [`ReadMode::Stream`];
//! - a [`Token`] reaches the wire only in the `Authorization` header, which
//!   only [`Https::send`] writes; no error, `Debug` output or URL holds it.
//!
//! Blocking: run every call off the UI thread.

mod host;
mod read;
mod token;

pub use host::Host;
pub use token::Token;

use crate::text::one_line;
use std::fmt;
use std::time::Duration;

/// Budget for one call, from DNS lookup to the last body byte.
pub const TIMEOUT: Duration = Duration::from_secs(15);
/// Largest response body read unless a request asks for another limit.
pub const DEFAULT_MAX_BODY: usize = 1024 * 1024;
/// No request may accept a larger body than this.
pub const MAX_BODY_CEILING: usize = 8 * 1024 * 1024;
/// The response headers kept; the rest are dropped.
pub const WANTED_HEADERS: [&str; 9] = [
    "content-type",
    "etag",
    "link",
    "retry-after",
    "x-ratelimit-limit",
    "x-ratelimit-remaining",
    "x-ratelimit-reset",
    "ratelimit",
    "ratelimit-policy",
];

const USER_AGENT: &str = concat!("senvakara/", env!("CARGO_PKG_VERSION"));
/// Headers a caller may not set: the client owns them.
const OWN_HEADERS: [&str; 8] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "user-agent",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// How a response body is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadMode {
    /// All of it, within the time budget and the body cap, or an error.
    Whole,
    /// For an endpoint that streams: whatever arrives within `window` and
    /// the body cap, ending at the last whole line, with
    /// [`Response::cut`] set when either limit ended the read.
    Stream { window: Duration },
}

/// A request to one of the allowed hosts. It holds no token; its `Debug`
/// shows only the method, host and path, because a sign-in body holds a
/// secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    method: Method,
    host: Host,
    path: String,
    headers: Vec<(&'static str, String)>,
    body: Option<String>,
    max_body: usize,
    read: ReadMode,
}

impl Request {
    /// A GET of `path` (with its query) on `host`. Fails with
    /// [`HttpError::Refused`] when the path could leave the host or the API
    /// ([`Host`] rules).
    pub fn get(host: Host, path: impl Into<String>) -> Result<Request, HttpError> {
        Request::new(Method::Get, host, path.into(), None)
    }

    /// A POST of `body` as `content_type`. Fails like [`Request::get`].
    pub fn post(
        host: Host,
        path: impl Into<String>,
        content_type: &str,
        body: String,
    ) -> Result<Request, HttpError> {
        Request::new(Method::Post, host, path.into(), Some(body))?
            .header("content-type", content_type)
    }

    fn new(
        method: Method,
        host: Host,
        path: String,
        body: Option<String>,
    ) -> Result<Request, HttpError> {
        if !host.allows(method, &path) {
            return Err(HttpError::Refused(format!(
                "This app does not send that request to {}.",
                host.name()
            )));
        }
        Ok(Request {
            method,
            host,
            path,
            headers: Vec::new(),
            body,
            max_body: DEFAULT_MAX_BODY,
            read: ReadMode::Whole,
        })
    }

    /// Adds a header. Fails with [`HttpError::Refused`] for a header the
    /// client owns (`authorization` among them) or a name or value that is
    /// not plain visible ASCII.
    pub fn header(mut self, name: &'static str, value: &str) -> Result<Request, HttpError> {
        let name_ok = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !OWN_HEADERS.contains(&name);
        let value_ok =
            value.len() <= 1024 && value.bytes().all(|b| b.is_ascii_graphic() || b == b' ');
        if !name_ok || !value_ok {
            return Err(HttpError::Refused(format!(
                "This app does not send the header {name:?} with that value."
            )));
        }
        self.headers.push((name, value.to_owned()));
        Ok(self)
    }

    /// Accepts a body of up to `bytes`, at most [`MAX_BODY_CEILING`].
    pub fn max_body(mut self, bytes: usize) -> Request {
        self.max_body = bytes.min(MAX_BODY_CEILING);
        self
    }

    /// Reads the body as a stream for `window` ([`ReadMode::Stream`]); the
    /// window is kept within [`TIMEOUT`].
    pub fn stream(mut self, window: Duration) -> Request {
        self.read = ReadMode::Stream {
            window: window.min(TIMEOUT),
        };
        self
    }

    pub fn method(&self) -> Method {
        self.method
    }

    pub fn host(&self) -> Host {
        self.host
    }

    /// Path and query, starting with `/`.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// `https://` + host + path: the only form of URL this client builds.
    pub fn url(&self) -> String {
        format!("https://{}{}", self.host.name(), self.path)
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("host", &self.host)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// A response with only the [`WANTED_HEADERS`], names in lower case. Any
/// status is a response, except a redirect.
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// A [`ReadMode::Stream`] read stopped at its window or the body cap.
    pub cut: bool,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// `Retry-After` in seconds when it is a number. Vercel and Cloudflare
    /// document it as seconds; the HTTP-date form is not read.
    pub fn retry_after_secs(&self) -> Option<u64> {
        self.header("retry-after")?.trim().parse().ok()
    }
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("headers", &self.headers)
            .field("body_bytes", &self.body.len())
            .field("cut", &self.cut)
            .finish()
    }
}

/// Why an exchange failed. No variant holds a token, a header or a body.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HttpError {
    /// The request was not sent: it broke a rule of this client.
    #[error("{0}")]
    Refused(String),
    /// The time budget ran out.
    #[error("no answer within {secs} seconds")]
    Timeout { secs: u64 },
    /// The body was larger than the request's cap.
    #[error("the response is larger than {limit} bytes")]
    TooLarge { status: u16, limit: usize },
    /// The server answered with a redirect, which is never followed.
    #[error("the server answered with a redirect ({status}), which this app never follows")]
    Redirected { status: u16 },
    /// The host could not be reached or the connection broke.
    #[error("{0}")]
    Network(String),
}

/// The blocking HTTPS client. `Send + Sync`; make one and share it.
pub struct Https {
    agent: ureq::Agent,
    timeout: Duration,
    /// The fake server tests send to instead of the real host. It exists
    /// only in this crate's own test build, so release code cannot set it.
    #[cfg(test)]
    base: Option<String>,
}

impl Https {
    pub fn new() -> Https {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(TIMEOUT))
            .user_agent(USER_AGENT)
            .build();
        Https {
            agent: config.new_agent(),
            timeout: TIMEOUT,
            #[cfg(test)]
            base: None,
        }
    }

    /// A client that sends to the plain-HTTP fake server at `base`
    /// (`http://127.0.0.1:<port>`) with a shorter budget. Tests only.
    #[cfg(test)]
    pub(crate) fn for_fake_server(base: String, timeout: Duration) -> Https {
        let config = ureq::Agent::config_builder()
            .https_only(false)
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .user_agent(USER_AGENT)
            .build();
        Https {
            agent: config.new_agent(),
            timeout,
            base: Some(base),
        }
    }

    /// Sends `request`, with `token` as `Authorization: Bearer` when given.
    /// Blocking, up to [`TIMEOUT`]. A 4xx or 5xx status is a response, not
    /// an error. Fails with [`HttpError::Redirected`] for a 3xx other than
    /// 304, [`HttpError::Timeout`], [`HttpError::TooLarge`] or
    /// [`HttpError::Network`]; the token is blanked out of any error text.
    pub fn send(&self, request: &Request, token: Option<&Token>) -> Result<Response, HttpError> {
        let url = self.url_of(request);
        read::exchange(&self.agent, &url, request, token, self.timeout).map_err(|error| {
            match (error, token) {
                (HttpError::Network(text), Some(token)) => {
                    HttpError::Network(one_line(&text.replace(token.expose(), "[redacted]")))
                }
                (error, _) => error,
            }
        })
    }

    fn url_of(&self, request: &Request) -> String {
        #[cfg(test)]
        if let Some(base) = &self.base {
            return format!("{base}{}", request.path);
        }
        request.url()
    }
}

impl Default for Https {
    fn default() -> Https {
        Https::new()
    }
}

impl fmt::Debug for Https {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Https").finish_non_exhaustive()
    }
}

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;
