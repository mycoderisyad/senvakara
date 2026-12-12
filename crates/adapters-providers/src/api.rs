//! What every provider call shares: the HTTPS client, the request budgets,
//! the memory of a rate limit, the last rate-limit headers, the mapping of
//! statuses to [`Error`], and the token blanked out of every error.

mod budget;

pub(crate) use budget::Budget;

use crate::https::{Https, Request, Response, Token};
use crate::Error;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Wait used when a 429 says nothing about how long.
const RATE_LIMIT_FALLBACK_SECS: u64 = 60;
/// Upper bound on a wait, so a skewed clock cannot block calls for hours.
const RATE_LIMIT_MAX_SECS: u64 = 3600;

/// The rate-limit state a provider last reported in its headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RateLimit {
    /// Requests allowed in the provider's window.
    pub limit: Option<u64>,
    /// Requests left in the window.
    pub remaining: Option<u64>,
    /// Seconds until the window resets.
    pub reset_in_secs: Option<u64>,
}

/// Reads a provider's rate-limit headers; the second argument is the time
/// now in seconds since 1970.
pub(crate) type ReadRateLimit = fn(&Response, u64) -> Option<RateLimit>;
/// Turns a non-2xx response (other than 429) into an [`Error`].
pub(crate) type Describe = fn(&Response) -> Error;

/// One provider's connection state. `Send + Sync`.
pub(crate) struct Api {
    https: Https,
    read_rate: ReadRateLimit,
    blocked_until: Mutex<Option<Instant>>,
    last_rate: Mutex<Option<RateLimit>>,
}

impl Api {
    pub(crate) fn new(https: Https, read_rate: ReadRateLimit) -> Api {
        Api {
            https,
            read_rate,
            blocked_until: Mutex::new(None),
            last_rate: Mutex::new(None),
        }
    }

    /// The rate-limit headers of the last answer that had them.
    pub(crate) fn rate_limit(&self) -> Option<RateLimit> {
        *lock(&self.last_rate)
    }

    /// Sends `request` within `budgets` and returns a 2xx response. Fails
    /// with [`Error::Budget`] or [`Error::RateLimited`] without touching the
    /// network while a wait is due, and with `describe`'s error for another
    /// status; the token is blanked out of every error.
    pub(crate) fn send(
        &self,
        token: &Token,
        request: &Request,
        budgets: &[&Budget],
        describe: Describe,
    ) -> Result<Response, Error> {
        self.exchange(token, request, budgets, describe)
            .map_err(|error| error.redacted(token.expose()))
    }

    fn exchange(
        &self,
        token: &Token,
        request: &Request,
        budgets: &[&Budget],
        describe: Describe,
    ) -> Result<Response, Error> {
        if let Some(retry_after_secs) = self.blocked_for() {
            return Err(Error::RateLimited { retry_after_secs });
        }
        let now = Instant::now();
        if let Some(wait) = budgets.iter().filter_map(|budget| budget.wait(now)).max() {
            return Err(Error::Budget {
                retry_after_secs: secs_up(wait),
            });
        }
        for budget in budgets {
            budget.take(now);
        }
        let response = self.https.send(request, Some(token))?;
        let rate = (self.read_rate)(&response, now_epoch());
        if rate.is_some() {
            *lock(&self.last_rate) = rate;
        }
        if response.status == 429 {
            let wait = response
                .retry_after_secs()
                .or_else(|| rate.and_then(|rate| rate.reset_in_secs))
                .unwrap_or(RATE_LIMIT_FALLBACK_SECS)
                .clamp(1, RATE_LIMIT_MAX_SECS);
            *lock(&self.blocked_until) = Instant::now().checked_add(Duration::from_secs(wait));
            return Err(Error::RateLimited {
                retry_after_secs: wait,
            });
        }
        if !(200..=299).contains(&response.status) {
            // The token goes before `describe` reads the body: it shortens the
            // message, and a cut-off token would no longer match the redaction.
            let body = blank(&response.body, token.expose().as_bytes());
            return Err(describe(&Response { body, ..response }));
        }
        Ok(response)
    }

    /// Seconds left of a remembered rate limit, rounded up.
    fn blocked_for(&self) -> Option<u64> {
        let mut blocked = lock(&self.blocked_until);
        let until = (*blocked)?;
        let now = Instant::now();
        if now >= until {
            *blocked = None;
            return None;
        }
        Some(secs_up(until - now))
    }
}

/// `body` with every copy of `secret` replaced by `[redacted]`.
fn blank(body: &[u8], secret: &[u8]) -> Vec<u8> {
    if secret.is_empty() {
        return body.to_vec();
    }
    let mut out = Vec::with_capacity(body.len());
    let mut rest = body;
    while !rest.is_empty() {
        if rest.starts_with(secret) {
            out.extend_from_slice(b"[redacted]");
            rest = &rest[secret.len()..];
        } else {
            out.push(rest[0]);
            rest = &rest[1..];
        }
    }
    out
}

fn secs_up(wait: Duration) -> u64 {
    let millis = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
    millis.div_ceil(1000).max(1)
}

pub(crate) fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// A panic elsewhere must not lock every later call out; both guarded
/// values stay valid whatever point a panic stopped at.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
