//! The HTTP answers of intake: status, headers and a fixed body.
//!
//! No answer reflects request input (MONITORING.md §10): the CORS headers are
//! fixed lists, `Access-Control-Allow-Origin` is `*` rather than the request's
//! origin, and refusal bodies are constant text. The only request-derived
//! value is the event id of a 200, which is 32 validated hex digits.

/// Why a request was refused. Each reason has one status and one fixed text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The path is not `/api/{project_id}/envelope` with or without `/`.
    NotFound,
    /// A method other than `POST` or `OPTIONS`.
    MethodNotAllowed,
    /// `X-Sentry-Auth` is present but cannot be read.
    MalformedAuth,
    /// No public key in the header, the query or the envelope `dsn`.
    MissingKey,
    /// The key is not one of the project's keys, or the `dsn` names another
    /// project.
    UnknownKey,
    /// Two authentication forms name different keys.
    KeysDisagree,
    /// The body as received is over [`super::Limits::max_body`].
    BodyTooLarge,
    /// The decompressed envelope is over [`super::Limits::max_envelope`].
    EnvelopeTooLarge,
    /// An `event` item is over [`super::Limits::max_event`].
    EventTooLarge,
    /// More items than [`super::Limits::max_items`].
    TooManyItems,
    /// A `Content-Encoding` other than identity, gzip or deflate.
    UnsupportedEncoding,
    /// The body does not inflate with the encoding it declares.
    BadCompression,
    /// The envelope does not follow the envelope grammar.
    MalformedEnvelope,
    /// The `event` item is not a JSON object.
    MalformedEvent,
    /// Too many requests from this client address.
    AddressRateLimited {
        /// Seconds until the next request is allowed, at least 1.
        retry_after: u64,
    },
    /// Too many events for this project key.
    KeyRateLimited {
        /// Seconds until the next event is allowed, at least 1.
        retry_after: u64,
    },
}

impl Reason {
    /// The HTTP status of the refusal.
    pub fn status(self) -> u16 {
        match self {
            Self::NotFound => 404,
            Self::MethodNotAllowed => 405,
            Self::MissingKey | Self::UnknownKey | Self::KeysDisagree => 403,
            Self::BodyTooLarge | Self::EnvelopeTooLarge | Self::EventTooLarge => 413,
            Self::TooManyItems => 413,
            Self::AddressRateLimited { .. } | Self::KeyRateLimited { .. } => 429,
            Self::MalformedAuth
            | Self::UnsupportedEncoding
            | Self::BadCompression
            | Self::MalformedEnvelope
            | Self::MalformedEvent => 400,
        }
    }

    /// The fixed text sent in `X-Sentry-Error` and the body's `detail`.
    pub fn detail(self) -> &'static str {
        match self {
            Self::NotFound => "not found",
            Self::MethodNotAllowed => "method not allowed",
            Self::MalformedAuth => "malformed X-Sentry-Auth header",
            Self::MissingKey => "missing public key",
            Self::UnknownKey => "unknown public key",
            Self::KeysDisagree => "authentication forms name different keys",
            Self::BodyTooLarge => "request body too large",
            Self::EnvelopeTooLarge => "envelope too large after decompression",
            Self::EventTooLarge => "event item too large",
            Self::TooManyItems => "too many items in envelope",
            Self::UnsupportedEncoding => "unsupported content encoding",
            Self::BadCompression => "body does not decompress",
            Self::MalformedEnvelope => "malformed envelope",
            Self::MalformedEvent => "malformed event payload",
            Self::AddressRateLimited { .. } => "too many requests from this address",
            Self::KeyRateLimited { .. } => "too many events for this key",
        }
    }
}

/// One HTTP answer for the listener to write as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// HTTP status code.
    pub status: u16,
    /// Header names and values, in the order to send them.
    pub headers: Vec<(&'static str, String)>,
    /// The body; empty for a preflight.
    pub body: String,
}

impl Answer {
    /// The value of the first header with this name, compared ignoring case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Headers a browser may read from an intake answer.
const EXPOSE_HEADERS: &str = "X-Sentry-Rate-Limits, Retry-After, X-Sentry-Error";

/// Request headers a browser may send. A fixed list instead of an echo of
/// `Access-Control-Request-Headers`, so no input is reflected.
const ALLOW_HEADERS: &str = "x-sentry-auth, content-type, content-encoding, \
     authorization, origin, referer, accept, baggage, sentry-trace";

/// Categories an event counts against, as SDKs name them in rate limits.
const EVENT_CATEGORIES: &str = "error;default";

fn cors() -> Vec<(&'static str, String)> {
    vec![
        ("Access-Control-Allow-Origin", "*".to_owned()),
        ("Access-Control-Expose-Headers", EXPOSE_HEADERS.to_owned()),
    ]
}

/// The 200 answer. `event_id` must already be 32 lowercase hex digits.
pub(super) fn accepted(event_id: Option<&str>) -> Answer {
    let mut headers = cors();
    headers.push(("Content-Type", "application/json".to_owned()));
    let body = match event_id {
        Some(id) => format!("{{\"id\":\"{id}\"}}"),
        None => "{}".to_owned(),
    };
    Answer {
        status: 200,
        headers,
        body,
    }
}

/// The answer to a CORS preflight (`OPTIONS`) on the envelope path.
pub(super) fn preflight() -> Answer {
    let mut headers = cors();
    headers.push(("Access-Control-Allow-Methods", "POST, OPTIONS".to_owned()));
    headers.push(("Access-Control-Allow-Headers", ALLOW_HEADERS.to_owned()));
    headers.push(("Access-Control-Max-Age", "86400".to_owned()));
    Answer {
        status: 200,
        headers,
        body: String::new(),
    }
}

/// The answer for a refusal.
pub(super) fn refused(reason: Reason) -> Answer {
    let mut headers = cors();
    headers.push(("Content-Type", "application/json".to_owned()));
    headers.push(("X-Sentry-Error", reason.detail().to_owned()));
    match reason {
        Reason::MethodNotAllowed => headers.push(("Allow", "POST, OPTIONS".to_owned())),
        Reason::AddressRateLimited { retry_after } => {
            headers.push(("Retry-After", retry_after.to_string()));
            headers.push(("X-Sentry-Rate-Limits", rate_limits(retry_after, "")));
        }
        Reason::KeyRateLimited { retry_after } => {
            headers.push(("Retry-After", retry_after.to_string()));
            headers.push((
                "X-Sentry-Rate-Limits",
                rate_limits(retry_after, EVENT_CATEGORIES),
            ));
        }
        _ => {}
    }
    Answer {
        status: reason.status(),
        headers,
        body: format!("{{\"detail\":\"{}\"}}", reason.detail()),
    }
}

/// One quota limit of `X-Sentry-Rate-Limits`:
/// `retry_after:categories:scope`. Empty categories mean every category; the
/// scope is `key` (SDKs ignore it).
pub(super) fn rate_limits(retry_after: u64, categories: &str) -> String {
    format!("{retry_after}:{categories}:key")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_limit_names_the_event_categories() {
        let answer = refused(Reason::KeyRateLimited { retry_after: 7 });
        assert_eq!(answer.status, 429);
        assert_eq!(answer.header("retry-after"), Some("7"));
        assert_eq!(
            answer.header("X-Sentry-Rate-Limits"),
            Some("7:error;default:key")
        );
    }

    #[test]
    fn an_address_limit_covers_every_category() {
        let answer = refused(Reason::AddressRateLimited { retry_after: 3 });
        assert_eq!(answer.header("X-Sentry-Rate-Limits"), Some("3::key"));
    }

    #[test]
    fn a_preflight_exposes_the_rate_limit_headers() {
        let answer = preflight();
        let exposed = answer.header("Access-Control-Expose-Headers").unwrap();
        assert!(exposed.contains("X-Sentry-Rate-Limits"));
        assert!(exposed.contains("Retry-After"));
        assert!(answer
            .header("Access-Control-Allow-Headers")
            .unwrap()
            .contains("x-sentry-auth"));
    }
}
