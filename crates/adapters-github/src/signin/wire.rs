//! Sign-in requests as plain data and the answers of GitHub's two sign-in
//! pages parsed. GitHub reports most sign-in outcomes as HTTP 200 with an
//! `error` field, so the field is read before the status. Nothing here
//! touches the network.

use super::{DeviceCode, Poll, Tokens, VERIFICATION_URI};
use crate::endpoint::{ACCESS_TOKEN_URL, DEVICE_CODE_URL};
use crate::names::encode;
use crate::secret::{is_token, wipe};
use crate::wire::{json, unreadable, Response};
use crate::Error;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::fmt;

/// Largest answer read from a sign-in page.
pub(crate) const MAX_BODY_BYTES: usize = 64 * 1024;
/// The grant type of a device-flow poll (RFC 8628).
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// Poll intervals are kept within these bounds, in seconds.
const MIN_INTERVAL_SECS: u64 = 5;
const MAX_INTERVAL_SECS: u64 = 60;
/// Added to the interval when GitHub answers `slow_down`.
const SLOW_DOWN_STEP_SECS: u64 = 5;
/// A code never lives longer than this here, in seconds.
const MAX_EXPIRES_SECS: u64 = 1800;
/// GitHub's documented default lifetime of a code, in seconds.
const DEFAULT_EXPIRES_SECS: u64 = 900;

/// A POST to one of the two sign-in pages. It never carries a token header.
#[derive(Debug)]
pub(crate) struct SignInRequest {
    /// [`DEVICE_CODE_URL`] or [`ACCESS_TOKEN_URL`].
    pub(crate) url: &'static str,
    pub(crate) form: Form,
}

/// An `application/x-www-form-urlencoded` body. It may hold a device code or
/// a refresh token, so `Debug` shows only its length, and it is wiped when
/// dropped.
pub(crate) struct Form(String);

impl Form {
    /// Encodes `pairs` as `name=value&...`, every byte outside the RFC 3986
    /// unreserved set percent-encoded (a valid form encoding).
    fn new(pairs: &[(&str, &str)]) -> Form {
        let fields: Vec<String> = pairs
            .iter()
            .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
            .collect();
        Form(fields.join("&"))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Form {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Form([{} bytes])", self.0.len())
    }
}

impl Drop for Form {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Asks for a user code. No `scope`: a GitHub App's permissions come from
/// the App, and its refresh token comes with token expiry turned on.
pub(crate) fn device_code_request(client_id: &str) -> SignInRequest {
    SignInRequest {
        url: DEVICE_CODE_URL,
        form: Form::new(&[("client_id", client_id)]),
    }
}

pub(crate) fn poll_request(client_id: &str, device_code: &str) -> SignInRequest {
    SignInRequest {
        url: ACCESS_TOKEN_URL,
        form: Form::new(&[
            ("client_id", client_id),
            ("device_code", device_code),
            ("grant_type", DEVICE_GRANT),
        ]),
    }
}

/// No `client_secret`: GitHub does not need one for a token made through
/// the device flow.
pub(crate) fn refresh_request(client_id: &str, refresh_token: &str) -> SignInRequest {
    SignInRequest {
        url: ACCESS_TOKEN_URL,
        form: Form::new(&[
            ("client_id", client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ]),
    }
}

/// The answer to [`device_code_request`]. Fails unless the code names
/// exactly [`VERIFICATION_URI`] and has the documented shape.
pub(crate) fn parse_device_code(response: &Response) -> Result<DeviceCode, Error> {
    #[derive(Deserialize)]
    struct Wire {
        error: Option<String>,
        device_code: Option<String>,
        user_code: Option<String>,
        verification_uri: Option<String>,
        expires_in: Option<u64>,
        interval: Option<u64>,
    }
    let status = response.status;
    let wire: Wire = read(response)?;
    if let Some(code) = wire.error.as_deref() {
        return Err(sign_in_error(status, code));
    }
    check_success(response)?;
    if wire.verification_uri.as_deref() != Some(VERIFICATION_URI) {
        return Err(unreadable(
            status,
            "GitHub named a sign-in page other than https://github.com/login/device",
        ));
    }
    let Some(user_code) = wire.user_code.filter(|code| is_user_code(code)) else {
        return Err(unreadable(
            status,
            "the user code is not of the form ABCD-1234",
        ));
    };
    let Some(device_code) = wire.device_code.filter(|code| is_token(code)) else {
        return Err(unreadable(status, "GitHub sent no usable device code"));
    };
    Ok(DeviceCode {
        user_code,
        verification_uri: VERIFICATION_URI.to_owned(),
        expires_in_secs: wire
            .expires_in
            .unwrap_or(DEFAULT_EXPIRES_SECS)
            .min(MAX_EXPIRES_SECS),
        interval_secs: clamp_interval(wire.interval.unwrap_or(MIN_INTERVAL_SECS)),
        device_code,
    })
}

/// The answer to a [`poll_request`] made `interval_secs` after the last one.
pub(crate) fn parse_poll(response: &Response, interval_secs: u64) -> Result<Poll, Error> {
    let status = response.status;
    let wire: TokenWire = read(response)?;
    if let Some(code) = wire.error.as_deref() {
        let current = clamp_interval(interval_secs);
        return match code {
            "authorization_pending" => Ok(Poll::Pending {
                interval_secs: current,
            }),
            "slow_down" => {
                let asked = wire.interval.unwrap_or(0);
                let grown = current.saturating_add(SLOW_DOWN_STEP_SECS).max(asked);
                Ok(Poll::Pending {
                    interval_secs: clamp_interval(grown),
                })
            }
            other => Err(sign_in_error(status, other)),
        };
    }
    check_success(response)?;
    tokens(wire, status).map(Poll::Done)
}

/// The answer to a [`refresh_request`]. Any `error` means the user must sign
/// in again: GitHub does not document the code words of a refused refresh.
pub(crate) fn parse_refresh(response: &Response) -> Result<Tokens, Error> {
    let status = response.status;
    let wire: TokenWire = read(response)?;
    if let Some(code) = wire.error.as_deref() {
        return Err(Error::SignInAgain(code_word(code)));
    }
    check_success(response)?;
    tokens(wire, status)
}

/// The access-token page's answer to a poll or a refresh. No `Debug`: it
/// holds tokens.
#[derive(Deserialize)]
struct TokenWire {
    error: Option<String>,
    interval: Option<u64>,
    access_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<u64>,
    refresh_token: Option<String>,
    refresh_token_expires_in: Option<u64>,
}

fn tokens(wire: TokenWire, status: u16) -> Result<Tokens, Error> {
    let Some(access) = wire.access_token.filter(|token| is_token(token)) else {
        return Err(unreadable(status, "GitHub sent no usable access token"));
    };
    if let Some(kind) = wire.token_type.as_deref() {
        if !kind.eq_ignore_ascii_case("bearer") {
            return Err(unreadable(
                status,
                "GitHub sent a token that is not a bearer token",
            ));
        }
    }
    // An empty refresh token is read as none, like an absent one.
    let refresh = match wire.refresh_token {
        Some(token) if token.is_empty() => None,
        Some(token) if is_token(&token) => Some(token),
        Some(_) => return Err(unreadable(status, "GitHub sent an unusable refresh token")),
        None => None,
    };
    Ok(Tokens {
        access,
        refresh_expires_in_secs: refresh.as_ref().and(wire.refresh_token_expires_in),
        refresh,
        expires_in_secs: wire.expires_in,
    })
}

/// Maps a sign-in `error` code word to the error a user can act on.
fn sign_in_error(status: u16, code: &str) -> Error {
    match code {
        "expired_token" | "token_expired" | "incorrect_device_code" | "bad_verification_code" => {
            Error::CodeExpired
        }
        "access_denied" => Error::AccessDenied,
        "device_flow_disabled" => Error::DeviceFlowDisabled,
        "incorrect_client_credentials" => Error::BadClientId,
        other => unreadable(
            status,
            &format!("GitHub refused the sign-in ({})", code_word(other)),
        ),
    }
}

/// GitHub's code word if it looks like one (1 to 64 of `a-z`, `0-9`, `_`),
/// so a hostile answer cannot put arbitrary text into a message.
fn code_word(code: &str) -> String {
    let plain = (1..=64).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if plain {
        code.to_owned()
    } else {
        "unknown_error".into()
    }
}

/// The answer as JSON. A body that is not JSON is unexpected, and named a
/// refusal when the status is not 2xx.
fn read<T: DeserializeOwned>(response: &Response) -> Result<T, Error> {
    let parsed = json(response);
    if parsed.is_err() {
        check_success(response)?;
    }
    parsed
}

/// An answer without an `error` field must still be a 2xx.
fn check_success(response: &Response) -> Result<(), Error> {
    if (200..=299).contains(&response.status) {
        Ok(())
    } else {
        Err(unreadable(
            response.status,
            "GitHub's sign-in page refused the request without saying why",
        ))
    }
}

fn clamp_interval(secs: u64) -> u64 {
    secs.clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS)
}

/// `ABCD-1234`: four upper-case letters or digits, a hyphen, four more.
fn is_user_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    bytes.len() == 9
        && bytes[4] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(at, b)| at == 4 || b.is_ascii_uppercase() || b.is_ascii_digit())
}
