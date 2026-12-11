//! Blocking GitHub REST client for the Workflows feature (ADR-032).
//!
//! It sends every request through the app's one HTTPS client in
//! `senvakara-adapters-providers` (ADR-046), which holds the host list, the
//! time-out and the body cap; the URL guard here stays as a second check. It
//! signs
//! the user in to a GitHub App through the device flow, lists the App's
//! installations and repositories the user reaches, reads repository
//! metadata and the newest commit and GitHub Actions run of a branch, and
//! registers a read-only deploy key. It also lists a repository's open
//! Dependabot, code scanning and secret scanning alerts. It has no async runtime, no storage
//! and no timer: the caller waits between sign-in polls. Blocking:
//! the caller runs each call off the UI thread (for example in
//! `spawn_blocking`) and passes the token, read from the OS credential store,
//! to that one call. Tokens, refresh tokens and device codes are never kept
//! here beyond the value handed back, and never appear in an [`Error`], a
//! `Debug` output or a log line.
//!
//! Requests go only to `https://api.github.com` and to GitHub's two sign-in
//! pages on `https://github.com`. Owner, repository and branch reach a URL
//! only after [`RepoName::parse`] and [`check_branch`] accept them.

mod account;
mod alerts;
mod cache;
mod client;
mod endpoint;
mod expiry;
mod keys;
mod names;
mod secret;
mod signin;
mod wire;

pub use alerts::{Alerts, CodeScanningAlert, DependabotAlert, SecretScanningAlert};
pub use client::Client;
pub use expiry::{expires_at, needs_refresh, REFRESH_MARGIN_SECS};
pub use names::{check_branch, RepoName};
pub use signin::{DeviceCode, Poll, Tokens, VERIFICATION_URI};

/// Repository metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// `owner/name` as GitHub spells it.
    pub full_name: String,
    pub private: bool,
    pub default_branch: String,
}

/// The newest commit of a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// 40 hex characters (SHA-1) or 64 (SHA-256 repositories).
    pub sha: String,
    /// First line of the commit message, at most 200 characters.
    pub message: String,
    /// `commit.author.date` as GitHub sent it (ISO 8601).
    pub date: Option<String>,
}

/// A GitHub Actions workflow run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub name: String,
    pub state: RunState,
    /// The run's page; empty unless it is on `https://github.com/`.
    pub url: String,
}

/// Where a workflow run stands, from its `status` and `conclusion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    Queued,
    Running,
    Passed,
    /// Completed without success; holds the conclusion word, such as
    /// `failure`, `cancelled` or `timed_out`.
    Failed(String),
    /// A status this client does not know; holds the status word.
    Other(String),
}

/// The signed-in GitHub user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub login: String,
    pub id: u64,
}

/// An installation of the GitHub App that the signed-in user can reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    pub id: u64,
    /// The user or organisation the App is installed on; empty if GitHub
    /// sent none.
    pub account: String,
    /// Whether the App reaches every repository of the account
    /// (`repository_selection` is `all`), not only selected ones.
    pub all_repositories: bool,
}

/// A deploy key on a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployKey {
    pub id: u64,
    pub title: String,
    /// The public key as GitHub returns it (`ssh-ed25519 AAAA...`).
    pub key: String,
    pub read_only: bool,
}

/// Why a call failed. No variant ever holds a token, a refresh token, a
/// device code, a header or the request; messages from GitHub are cut to one
/// line of 200 characters.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Input was refused before anything was sent; holds the reason.
    #[error("{0}")]
    Invalid(String),
    /// HTTP 401.
    #[error("GitHub did not accept the token: it is wrong, expired or revoked. Create a new token and save it again.")]
    Unauthorized,
    /// HTTP 403 that is not a rate limit; holds GitHub's message.
    #[error("GitHub refused the request because the token lacks a permission ({0}).")]
    Forbidden(String),
    /// HTTP 404. GitHub also answers 404 for a private repository the token
    /// cannot see.
    #[error("The repository or branch was not found, or the token has no access to it.")]
    NotFound,
    /// HTTP 422; holds GitHub's message.
    #[error("GitHub rejected the request: {0}")]
    Rejected(String),
    /// The rate limit is used up; until it resets every call fails at once
    /// without touching the network.
    #[error("The GitHub rate limit is used up. Try again in {retry_after_secs} seconds.")]
    RateLimited { retry_after_secs: u64 },
    /// The sign-in code ran out (`expired_token`), or GitHub no longer
    /// knows it (`incorrect_device_code`).
    #[error("The sign-in code has expired or is no longer valid. Start the GitHub sign-in again.")]
    CodeExpired,
    /// The user refused the sign-in on GitHub (`access_denied`).
    #[error("The GitHub sign-in was refused on GitHub. Start it again and choose Authorize to connect the account.")]
    AccessDenied,
    /// The GitHub App does not allow the device flow
    /// (`device_flow_disabled`).
    #[error("Device flow is not enabled for this GitHub App. The App's owner must tick \"Enable Device Flow\" in the App's settings on GitHub.")]
    DeviceFlowDisabled,
    /// GitHub knows no GitHub App with this client ID
    /// (`incorrect_client_credentials`).
    #[error("GitHub does not accept this client ID: it is not the client ID of a GitHub App. Check the client ID in the App's settings on GitHub.")]
    BadClientId,
    /// GitHub refused to refresh the sign-in, for example because the
    /// refresh token expired or was used; holds GitHub's code word.
    #[error("GitHub no longer accepts the saved sign-in ({0}). Sign in to GitHub again.")]
    SignInAgain(String),
    /// GitHub could not be reached or the connection broke.
    #[error("Could not reach GitHub: {0}")]
    Network(String),
    /// Any other status, or a body this client cannot read.
    #[error("GitHub answered with an unexpected status {status}: {message}")]
    Unexpected { status: u16, message: String },
}

impl Error {
    /// The same error with every copy of each of `secrets` blanked out.
    pub(crate) fn redacted_all(self, secrets: &[&str]) -> Error {
        secrets
            .iter()
            .fold(self, |error, secret| error.redacted(secret))
    }

    /// The same error with every copy of `secret` blanked out. Nothing should
    /// ever put a secret into a message; this is the last guard if a server
    /// or a transport error echoes it.
    pub(crate) fn redacted(self, secret: &str) -> Error {
        if secret.is_empty() {
            return self;
        }
        let clean = |text: String| text.replace(secret, "[redacted]");
        match self {
            Error::Invalid(text) => Error::Invalid(clean(text)),
            Error::Forbidden(text) => Error::Forbidden(clean(text)),
            Error::Rejected(text) => Error::Rejected(clean(text)),
            Error::Network(text) => Error::Network(clean(text)),
            Error::SignInAgain(text) => Error::SignInAgain(clean(text)),
            Error::Unexpected { status, message } => Error::Unexpected {
                status,
                message: clean(message),
            },
            other => other,
        }
    }
}
