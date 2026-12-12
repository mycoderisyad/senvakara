//! `/hb/<token>`: a heartbeat ping (MON-IMPL-44).
//!
//! A job on another host calls the public address of the hub's reverse
//! proxy after each run, for example
//! `curl -fsS -m 10 --retry 3 https://hub.example.org/hb/<token>`. GET,
//! HEAD and POST count alike; a POST body (up to 16 KiB) is read and
//! dropped. A known token answers 200 `OK`; anything else answers 404
//! with no body and before any body is read, so a guess learns nothing
//! and holds no worker. Pings are rate limited per client address,
//! unknown tokens included.

use std::io::BufReader;
use std::net::{IpAddr, TcpStream};

use senvakara_monitor_core::envelope::{Answer, Limits, RateVerdict};

use super::http::{self, DeadlineReader, HttpError, Request};
use super::Intake;
use crate::hub::checks::spec::is_token;

/// Largest POST body a ping may carry.
const MAX_PING_BODY: usize = 16 * 1024;

/// Per client address: 120 pings a minute, bursts of 60, enough for a
/// host running many jobs every minute behind one address.
fn limits() -> Limits {
    Limits {
        address_per_minute: 120,
        address_burst: 60,
        ..Limits::default()
    }
}

pub(super) fn answer(
    intake: &Intake,
    request: &Request,
    client: IpAddr,
    reader: &mut BufReader<DeadlineReader<'_>>,
    out: &mut &TcpStream,
) -> Result<Answer, HttpError> {
    if !matches!(request.method.as_str(), "GET" | "HEAD" | "POST") {
        let mut answer = http::plain(405, "");
        answer.headers.push(("Allow", "GET, HEAD, POST".to_owned()));
        return Ok(answer);
    }
    let verdict =
        intake
            .beat_rate
            .lock()
            .unwrap()
            .check_address(client, intake.rate_ms(), &limits());
    if let RateVerdict::RetryAfter(secs) = verdict {
        let mut answer = http::plain(429, "");
        answer.headers.push(("Retry-After", secs.to_string()));
        return Ok(answer);
    }
    // A malformed framing or expectation is refused whatever the token.
    request.body_kind()?;
    request.expects_continue()?;
    let token = request.path().strip_prefix("/hb/").unwrap_or_default();
    let token = token.strip_suffix('/').unwrap_or(token);
    let found = if is_token(token) {
        intake.tokens.lock().unwrap().find(&intake.hub, token)
    } else {
        None
    };
    // An unknown token is answered before its body: a guess must not hold
    // a worker while it sends one slowly.
    let Some(id) = found else {
        return Ok(http::plain(404, ""));
    };
    let body = super::read_body(request, reader, out, MAX_PING_BODY)?;
    if body.len() > MAX_PING_BODY {
        return Ok(http::plain(413, ""));
    }
    intake.hub.ping(&id);
    Ok(http::plain(200, "OK\n"))
}
