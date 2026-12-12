//! Why a provider call failed, as outcomes the Connections screen can act
//! on: "connect again", "a permission is missing", "the plan does not
//! include it", "wait", rather than a status dump.

use crate::https::HttpError;

/// A failed provider call. No variant ever holds a token, a header or the
/// request; text from the provider is cut to one line of 200 characters.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Input was refused before anything was sent; holds the reason.
    #[error("{0}")]
    Invalid(String),
    /// The provider does not accept the token (HTTP 401, or what the
    /// provider documents as a dead token): ask the user to connect again.
    #[error("The provider no longer accepts this token: it is wrong, expired or revoked. Connect again with a new token.")]
    ConnectAgain,
    /// HTTP 403: the token lacks a permission; holds the provider's words.
    #[error("The token lacks a permission this needs ({0}). Add it to the token, or create a new token, and connect again.")]
    MissingPermission(String),
    /// HTTP 404, also given for something the token cannot see.
    #[error("Not found, or the token cannot see it.")]
    NotFound,
    /// The provider's plan does not include this (HTTP 402, or a documented
    /// plan refusal); holds the provider's words.
    #[error("The provider's current plan does not include this ({0}).")]
    PlanLimit(String),
    /// HTTP 429. Until the wait is over every call fails at once without
    /// touching the network.
    #[error("The provider's rate limit is used up. Try again in {retry_after_secs} seconds.")]
    RateLimited { retry_after_secs: u64 },
    /// This app's own request budget for the provider is used up, so it
    /// stays below the provider's limit.
    #[error("This app paused its calls to stay below the provider's limit. Try again in {retry_after_secs} seconds.")]
    Budget { retry_after_secs: u64 },
    /// HTTP 400 or 422; holds the provider's words.
    #[error("The provider rejected the request: {0}")]
    Rejected(String),
    /// HTTP 5xx.
    #[error("The provider is not available right now (status {status}). Try again later.")]
    Unavailable { status: u16 },
    /// The provider could not be reached, took too long, or the connection
    /// broke.
    #[error("Could not reach the provider: {0}")]
    Network(String),
    /// Any other status, a redirect, an oversize body, or a body this crate
    /// cannot read.
    #[error("The provider answered with an unexpected status {status}: {message}")]
    Unexpected { status: u16, message: String },
}

impl Error {
    /// The error for a non-2xx status other than 429, with `message` from
    /// the provider's body.
    pub(crate) fn from_status(status: u16, message: String) -> Error {
        match status {
            401 => Error::ConnectAgain,
            402 => Error::PlanLimit(message),
            403 => Error::MissingPermission(message),
            404 => Error::NotFound,
            400 | 422 => Error::Rejected(message),
            500..=599 => Error::Unavailable { status },
            status => Error::Unexpected { status, message },
        }
    }

    /// The error for a 2xx body this crate cannot read.
    pub(crate) fn unreadable(status: u16, what: &str) -> Error {
        Error::Unexpected {
            status,
            message: what.into(),
        }
    }

    /// The same error with every copy of `secret` blanked out. Nothing should
    /// ever put a secret into a message; this is the last guard if a server
    /// echoes it.
    pub(crate) fn redacted(self, secret: &str) -> Error {
        if secret.is_empty() {
            return self;
        }
        let clean = |text: String| text.replace(secret, "[redacted]");
        match self {
            Error::Invalid(text) => Error::Invalid(clean(text)),
            Error::MissingPermission(text) => Error::MissingPermission(clean(text)),
            Error::PlanLimit(text) => Error::PlanLimit(clean(text)),
            Error::Rejected(text) => Error::Rejected(clean(text)),
            Error::Network(text) => Error::Network(clean(text)),
            Error::Unexpected { status, message } => Error::Unexpected {
                status,
                message: clean(message),
            },
            other => other,
        }
    }
}

impl From<HttpError> for Error {
    fn from(error: HttpError) -> Error {
        match error {
            HttpError::Refused(text) => Error::Invalid(text),
            HttpError::Timeout { secs } => {
                Error::Network(format!("no answer within {secs} seconds"))
            }
            HttpError::TooLarge { status, limit } => Error::Unexpected {
                status,
                message: format!("the response is larger than {} KiB", limit / 1024),
            },
            HttpError::Redirected { status } => Error::Unexpected {
                status,
                message: "a redirect, which this app never follows".into(),
            },
            HttpError::Network(text) => Error::Network(text),
        }
    }
}
