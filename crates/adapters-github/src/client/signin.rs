//! Sign-in calls of the [`Client`]: the device flow and the token refresh
//! (ADR-032, point 2). They go only to GitHub's two sign-in pages, as form
//! POSTs without an `Authorization` header, an ETag or the rate-limit memory
//! of the API calls; a 429 or `retry-after` still ends the call with
//! [`Error::RateLimited`]. Nothing here waits: the caller polls again after
//! the interval it is given.

use super::transport::HttpRequest;
use super::{now_epoch, Client};
use crate::secret::is_token;
use crate::signin::{self, check_client_id, SignInRequest};
use crate::wire::{self, Method, Response};
use crate::{DeviceCode, Error, Poll, Tokens};

impl Client {
    /// Starts a sign-in: asks GitHub for a user code for the GitHub App
    /// `client_id`. Blocking. Fails with [`Error::Invalid`] for a malformed
    /// client ID, [`Error::BadClientId`] when it is not a GitHub App's,
    /// [`Error::DeviceFlowDisabled`] when the App does not allow the device
    /// flow, and with [`Error::Unexpected`] when GitHub names a page other
    /// than [`VERIFICATION_URI`](crate::VERIFICATION_URI).
    /// POST https://github.com/login/device/code
    pub fn device_code(&self, client_id: &str) -> Result<DeviceCode, Error> {
        check_client_id(client_id)?;
        self.sign_in(
            &signin::device_code_request(client_id),
            &[],
            signin::parse_device_code,
        )
    }

    /// Asks once whether the user has entered `code`. Blocking. Returns
    /// [`Poll::Pending`] with the seconds to wait before the next poll, and
    /// stores that interval in `code` too, raised when GitHub asks to slow
    /// down; never poll sooner. Fails with [`Error::CodeExpired`] (start
    /// again), [`Error::AccessDenied`], [`Error::DeviceFlowDisabled`] or
    /// [`Error::BadClientId`].
    /// POST https://github.com/login/oauth/access_token
    pub fn poll_device(&self, client_id: &str, code: &mut DeviceCode) -> Result<Poll, Error> {
        check_client_id(client_id)?;
        let request = signin::poll_request(client_id, code.secret());
        let interval_secs = code.interval_secs;
        let poll = self.sign_in(&request, &[code.secret()], |response| {
            signin::parse_poll(response, interval_secs)
        })?;
        if let Poll::Pending { interval_secs } = &poll {
            code.interval_secs = *interval_secs;
        }
        Ok(poll)
    }

    /// Exchanges `refresh_token` for a new token pair. Blocking. GitHub
    /// invalidates the old pair once this succeeds, so store the new one
    /// before anything else uses a token. Fails with
    /// [`Error::SignInAgain`] when GitHub refuses the refresh token, and
    /// with [`Error::Invalid`] when it is not token-shaped.
    /// POST https://github.com/login/oauth/access_token
    pub fn refresh(&self, client_id: &str, refresh_token: &str) -> Result<Tokens, Error> {
        check_client_id(client_id)?;
        if !is_token(refresh_token) {
            return Err(Error::Invalid(
                "The saved GitHub sign-in cannot be used. Sign in to GitHub again.".into(),
            ));
        }
        self.sign_in(
            &signin::refresh_request(client_id, refresh_token),
            &[refresh_token],
            signin::parse_refresh,
        )
    }

    /// Sends one sign-in request, parses the answer, and blanks `secrets`
    /// and the whole request body out of any error on the way back.
    fn sign_in<T>(
        &self,
        request: &SignInRequest,
        secrets: &[&str],
        parse: impl FnOnce(&Response) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let body = request.form.as_str();
        let headers = vec![
            ("accept", "application/json".to_owned()),
            (
                "content-type",
                "application/x-www-form-urlencoded".to_owned(),
            ),
        ];
        self.exchange(&HttpRequest {
            method: Method::Post,
            url: request.url,
            headers,
            body: Some(body),
            token: None,
            max_body: signin::MAX_BODY_BYTES,
        })
        .and_then(|response| {
            if let Some(retry_after_secs) = wire::rate_limit_wait(&response, now_epoch()) {
                return Err(Error::RateLimited { retry_after_secs });
            }
            parse(&response)
        })
        // The whole body first: once a part of it is blanked, the body no
        // longer matches.
        .map_err(|error| error.redacted(body).redacted_all(secrets))
    }
}

#[cfg(test)]
mod tests;
