//! Why provider data is not shown: a typed reason and one sentence, in
//! place of the data, never an error dump. `PlanLimit`, `MissingPermission`,
//! `RateLimited` and `Budget` of the adapters each keep their own reason.

use senvakara_adapters_github::Error as GhError;
use senvakara_adapters_providers::Error as PError;
use serde::Serialize;

use crate::monitoring::connections::scrub;

/// Provider data, or why there is none.
pub type Fetched<T> = Result<T, Unavailable>;

/// The reason data is not available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "reason")]
pub enum Reason {
    /// No connection is linked, or GitHub is not signed in.
    NotConnected,
    /// The provider refuses the token: connect again.
    ConnectAgain,
    /// The token lacks a permission.
    MissingPermission,
    /// The provider's plan does not include it.
    PlanLimit,
    /// The provider's rate limit is used up.
    RateLimited { retry_after_secs: u64 },
    /// This app paused its calls to stay inside the provider's limit.
    Budget { retry_after_secs: u64 },
    /// The project, script or repository is gone or out of reach.
    NotFound,
    /// The provider has no such data for this component.
    NotOffered,
    /// Anything else: unreachable, an unexpected answer.
    Failed,
}

/// "Not available: <sentence>" in the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unavailable {
    #[serde(flatten)]
    pub reason: Reason,
    pub sentence: String,
}

impl Unavailable {
    pub(crate) fn new(reason: Reason, sentence: impl Into<String>) -> Unavailable {
        Unavailable {
            reason,
            sentence: sentence.into(),
        }
    }

    pub(crate) fn not_offered(what: &str) -> Unavailable {
        Unavailable::new(
            Reason::NotOffered,
            format!("{what} is not offered by this provider."),
        )
    }

    /// How long this outcome may be served from the cache instead of the
    /// usual time: a rate-limit wait, or not at all for local states.
    pub(crate) fn hold_secs(&self, usual: u64) -> u64 {
        match self.reason {
            Reason::RateLimited { retry_after_secs } | Reason::Budget { retry_after_secs } => {
                retry_after_secs.clamp(1, usual.max(1))
            }
            Reason::NotConnected | Reason::ConnectAgain => 0,
            _ => usual,
        }
    }
}

/// The outcome of a failed Vercel, Cloudflare or Supabase call. `token` is
/// blanked out of the sentence once more.
pub(crate) fn from_provider(error: PError, token: &str) -> Unavailable {
    let sentence = scrub(&error.to_string(), token);
    let reason = match error {
        PError::ConnectAgain => Reason::ConnectAgain,
        PError::MissingPermission(_) => Reason::MissingPermission,
        PError::PlanLimit(_) => Reason::PlanLimit,
        PError::RateLimited { retry_after_secs } => Reason::RateLimited { retry_after_secs },
        PError::Budget { retry_after_secs } => Reason::Budget { retry_after_secs },
        PError::NotFound => Reason::NotFound,
        PError::Invalid(_)
        | PError::Rejected(_)
        | PError::Unavailable { .. }
        | PError::Network(_)
        | PError::Unexpected { .. } => Reason::Failed,
    };
    Unavailable::new(reason, sentence)
}

/// The outcome of a failed GitHub call.
pub(crate) fn from_github(error: GhError, token: &str) -> Unavailable {
    let reason = match &error {
        GhError::Unauthorized => {
            return Unavailable::new(
                Reason::ConnectAgain,
                "GitHub no longer accepts the account's token. Sign in to GitHub again.",
            )
        }
        GhError::Forbidden(_) => Reason::MissingPermission,
        GhError::NotFound => Reason::NotFound,
        GhError::RateLimited { retry_after_secs } => Reason::RateLimited {
            retry_after_secs: *retry_after_secs,
        },
        _ => Reason::Failed,
    };
    Unavailable::new(reason, scrub(&error.to_string(), token))
}
