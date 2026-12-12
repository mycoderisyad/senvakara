//! The intake decision: from a request description to an answer.
//!
//! [`check_head`] runs on what is known before the body is read (route,
//! preflight, rate per address, `Content-Length`, encoding, the key of the
//! header and the query); [`finish`] runs on the body. [`decide`] is both.

use super::answer::{accepted, preflight, refused};
use super::decode::{decode_body, Encoding};
use super::event::{normalize_event, Event};
use super::parse::parse_envelope;
use super::rate::{RateLimiter, RateVerdict};
use super::route::{agree, is_known, parse_auth_header, parse_dsn, query_key, route, Method};
use super::{Answer, Head, Limits, ProjectKey, Reason, Route};

/// What to do with a request.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Store the event (if any) and send the answer.
    Accept(Box<Accepted>),
    /// A CORS preflight: send the answer, there is no body to read.
    Preflight(Answer),
    /// Store nothing and send the answer.
    Refuse {
        /// Why.
        reason: Reason,
        /// The answer to send.
        answer: Answer,
    },
}

impl Decision {
    /// The answer to send, whatever the decision.
    pub fn answer(&self) -> &Answer {
        match self {
            Self::Accept(accepted) => &accepted.answer,
            Self::Preflight(answer) | Self::Refuse { answer, .. } => answer,
        }
    }

    fn refuse(reason: Reason) -> Self {
        Self::Refuse {
            reason,
            answer: refused(reason),
        }
    }
}

/// An accepted envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct Accepted {
    /// The project of the path.
    pub project_id: String,
    /// The public key that authenticated it.
    pub public_key: String,
    /// The event to scrub, group and store; `None` for an envelope of
    /// dropped items only.
    pub event: Option<Event>,
    /// Items of a known type accepted and dropped.
    pub dropped: u32,
    /// Items of an unknown type skipped.
    pub unknown: u32,
    /// The 200 answer with the event id.
    pub answer: Answer,
}

/// The checks that need no body. `Err` carries the final decision: a
/// refusal, or the preflight answer for `OPTIONS`.
///
/// Takes one token from the client address's bucket for every `POST` on
/// the envelope path, refused or not.
pub fn check_head(
    head: &Head<'_>,
    keys: &[ProjectKey],
    limits: &Limits,
    limiter: &mut RateLimiter,
    now_ms: u64,
) -> Result<Route, Decision> {
    let (method, project) = route(head).map_err(Decision::refuse)?;
    if method == Method::Options {
        return Err(Decision::Preflight(preflight()));
    }
    if let RateVerdict::RetryAfter(retry_after) = limiter.check_address(head.client, now_ms, limits)
    {
        return Err(Decision::refuse(Reason::AddressRateLimited { retry_after }));
    }
    let too_long = head
        .content_length
        .is_some_and(|length| length > limits.max_body as u64);
    if too_long {
        return Err(Decision::refuse(Reason::BodyTooLarge));
    }
    Encoding::from_header(head.content_encoding).map_err(Decision::refuse)?;
    let mut key = match head.x_sentry_auth {
        Some(value) => parse_auth_header(value).map_err(Decision::refuse)?,
        None => None,
    };
    if let Some(from_query) = query_key(head.target).map_err(Decision::refuse)? {
        agree(&mut key, from_query).map_err(Decision::refuse)?;
    }
    if let Some(key) = &key {
        if !is_known(keys, project, key) {
            return Err(Decision::refuse(Reason::UnknownKey));
        }
    }
    Ok(Route {
        project_id: project.to_owned(),
        key,
    })
}

/// The checks on the body of a request that passed [`check_head`].
pub fn finish(
    route: Route,
    head: &Head<'_>,
    body: &[u8],
    keys: &[ProjectKey],
    limits: &Limits,
    limiter: &mut RateLimiter,
    now_ms: u64,
) -> Decision {
    match accept(route, head, body, keys, limits, limiter, now_ms) {
        Ok(accepted) => Decision::Accept(Box::new(accepted)),
        Err(reason) => Decision::refuse(reason),
    }
}

/// [`check_head`] then [`finish`], for a body already read in full.
pub fn decide(
    head: &Head<'_>,
    body: &[u8],
    keys: &[ProjectKey],
    limits: &Limits,
    limiter: &mut RateLimiter,
    now_ms: u64,
) -> Decision {
    match check_head(head, keys, limits, limiter, now_ms) {
        Ok(route) => finish(route, head, body, keys, limits, limiter, now_ms),
        Err(decision) => decision,
    }
}

fn accept(
    route: Route,
    head: &Head<'_>,
    body: &[u8],
    keys: &[ProjectKey],
    limits: &Limits,
    limiter: &mut RateLimiter,
    now_ms: u64,
) -> Result<Accepted, Reason> {
    let encoding = Encoding::from_header(head.content_encoding)?;
    let bytes = decode_body(body, encoding, limits.max_body, limits.max_envelope)?;
    let envelope = parse_envelope(&bytes, limits)?;
    let mut key = route.key;
    if let Some(dsn) = &envelope.dsn {
        let (dsn_key, dsn_project) = parse_dsn(dsn).ok_or(Reason::UnknownKey)?;
        if dsn_project != route.project_id {
            return Err(Reason::UnknownKey);
        }
        agree(&mut key, dsn_key)?;
    }
    let key = key.ok_or(Reason::MissingKey)?;
    if !is_known(keys, &route.project_id, &key) {
        return Err(Reason::UnknownKey);
    }
    let event = match envelope.event {
        Some(payload) => Some(
            normalize_event(payload, envelope.event_id.as_deref())
                .map_err(|_| Reason::MalformedEvent)?,
        ),
        None => None,
    };
    if event.is_some() {
        if let RateVerdict::RetryAfter(retry_after) = limiter.check_key(&key, now_ms, limits) {
            return Err(Reason::KeyRateLimited { retry_after });
        }
    }
    let id = event
        .as_ref()
        .map(|event| event.event_id.clone())
        .or(envelope.event_id);
    Ok(Accepted {
        project_id: route.project_id,
        public_key: key,
        event,
        dropped: envelope.dropped,
        unknown: envelope.unknown,
        answer: accepted(id.as_deref()),
    })
}
