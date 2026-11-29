//! Sign-in to a GitHub App through the OAuth device flow (ADR-032, point 2):
//! the user code the user enters at [`VERIFICATION_URI`], the answer to each
//! poll, and the tokens GitHub hands back. There is no client secret, no
//! callback and no listener, and nothing here sleeps or loops: the caller
//! waits [`DeviceCode::interval_secs`] (or the interval of the last
//! [`Poll::Pending`]) between polls.

mod wire;

pub(crate) use wire::{
    device_code_request, parse_device_code, parse_poll, parse_refresh, poll_request,
    refresh_request, SignInRequest, MAX_BODY_BYTES,
};

use crate::secret::wipe;
use crate::Error;
use std::fmt;

/// The only page a user is ever sent to for entering the code. A code that
/// names any other page is refused, because the app opens it in the
/// user's browser.
pub const VERIFICATION_URI: &str = "https://github.com/login/device";
/// Longest client ID accepted.
const CLIENT_ID_MAX: usize = 64;

/// A sign-in in progress: show [`user_code`](Self::user_code) and open
/// [`verification_uri`](Self::verification_uri), then poll with it.
pub struct DeviceCode {
    /// Eight letters and digits with a hyphen, such as `WDJB-MJHT`.
    pub user_code: String,
    /// Always [`VERIFICATION_URI`].
    pub verification_uri: String,
    /// Seconds until the code expires, at most 1,800.
    pub expires_in_secs: u64,
    /// Seconds to wait before the next poll, 5 to 60. A poll that GitHub
    /// asks to slow down raises it.
    pub interval_secs: u64,
    /// The secret half that proves the poll comes from this sign-in.
    device_code: String,
}

impl DeviceCode {
    pub(crate) fn secret(&self) -> &str {
        &self.device_code
    }
}

impl fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceCode")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("expires_in_secs", &self.expires_in_secs)
            .field("interval_secs", &self.interval_secs)
            .field("device_code", &"[redacted]")
            .finish()
    }
}

impl Drop for DeviceCode {
    fn drop(&mut self) {
        wipe(&mut self.device_code);
    }
}

/// The answer to one poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poll {
    /// The user has not entered the code yet; poll again after
    /// `interval_secs`.
    Pending { interval_secs: u64 },
    /// The user approved the sign-in.
    Done(Tokens),
}

/// A user access token with, when the GitHub App expires its tokens, the
/// refresh token and both lifetimes. `Debug` never prints either token.
#[derive(Clone, PartialEq, Eq)]
pub struct Tokens {
    /// The user access token, sent as a Bearer header.
    pub access: String,
    /// Exchanged for a new pair by [`Client::refresh`](crate::Client::refresh);
    /// `None` when the App's tokens do not expire.
    pub refresh: Option<String>,
    /// Seconds the access token lives (28,800 today); `None` when it does
    /// not expire.
    pub expires_in_secs: Option<u64>,
    /// Seconds the refresh token lives; `None` without a refresh token.
    pub refresh_expires_in_secs: Option<u64>,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tokens")
            .field("access", &"[redacted]")
            .field("refresh", &self.refresh.as_ref().map(|_| "[redacted]"))
            .field("expires_in_secs", &self.expires_in_secs)
            .field("refresh_expires_in_secs", &self.refresh_expires_in_secs)
            .finish()
    }
}

/// Checks a GitHub App client ID before it goes into a request: 1 to 64
/// letters, digits, dots, hyphens or underscores.
pub(crate) fn check_client_id(client_id: &str) -> Result<(), Error> {
    let valid = (1..=CLIENT_ID_MAX).contains(&client_id.len())
        && client_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if valid {
        Ok(())
    } else {
        Err(Error::Invalid(
            "The GitHub App client ID must be 1 to 64 letters, digits, dots, hyphens or underscores. Copy it again from the App's settings on GitHub.".into(),
        ))
    }
}

#[cfg(test)]
mod tests;
