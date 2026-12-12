//! The shared call rules against the fake server: 429 with `Retry-After`,
//! 401 as "connect again", the budget, and the token kept out of errors.

use super::*;
use crate::https::fake::{reply, FakeServer};
use crate::https::{Host, HttpError};

const SECRET: &str = "tok_api-secret-77";

fn token() -> Token {
    Token::new(SECRET.into()).unwrap()
}

fn api(server: &FakeServer) -> Api {
    Api::new(
        Https::for_fake_server(server.base.clone(), Duration::from_millis(800)),
        |response, _| {
            let remaining = response.header("x-ratelimit-remaining")?.parse().ok();
            Some(RateLimit {
                remaining,
                ..RateLimit::default()
            })
        },
    )
}

/// Echoes the body back as the message, so a test can see whether a
/// server's echo of the token survives.
fn echo(response: &Response) -> Error {
    Error::from_status(
        response.status,
        String::from_utf8_lossy(&response.body).into_owned(),
    )
}

fn request() -> Request {
    Request::get(Host::Vercel, "/v2/user").unwrap()
}

fn assert_clean(error: &Error) {
    let text = format!("{error} {error:?}");
    assert!(!text.contains(SECRET), "the token leaked: {text}");
}

#[test]
fn a_429_is_rate_limited_with_its_wait_and_later_calls_skip_the_network() {
    let server = FakeServer::start(vec![reply(
        429,
        &[("retry-after", "30"), ("x-ratelimit-remaining", "0")],
        "{}",
    )]);
    let api = api(&server);
    let budget = Budget::new(10, Duration::from_secs(60));
    let first = api.send(&token(), &request(), &[&budget], echo);
    assert_eq!(
        first,
        Err(Error::RateLimited {
            retry_after_secs: 30
        })
    );
    assert_eq!(api.rate_limit().and_then(|rate| rate.remaining), Some(0));
    let second = api
        .send(&token(), &request(), &[&budget], echo)
        .unwrap_err();
    assert!(
        matches!(second, Error::RateLimited { retry_after_secs } if (29..=30).contains(&retry_after_secs))
    );
    assert_eq!(server.seen().len(), 1);
}

#[test]
fn a_429_without_a_wait_falls_back_to_a_minute() {
    let server = FakeServer::start(vec![reply(429, &[], "")]);
    let api = api(&server);
    assert_eq!(
        api.send(&token(), &request(), &[], echo),
        Err(Error::RateLimited {
            retry_after_secs: 60
        })
    );
}

#[test]
fn a_401_means_connect_again() {
    let server = FakeServer::start(vec![reply(401, &[], r#"{"error":{"message":"x"}}"#)]);
    assert_eq!(
        api(&server).send(&token(), &request(), &[], echo),
        Err(Error::ConnectAgain)
    );
}

#[test]
fn a_used_up_budget_refuses_without_touching_the_network() {
    let server = FakeServer::start(vec![reply(200, &[], "{}")]);
    let api = api(&server);
    let budget = Budget::new(1, Duration::from_secs(60));
    assert!(api.send(&token(), &request(), &[&budget], echo).is_ok());
    let error = api
        .send(&token(), &request(), &[&budget], echo)
        .unwrap_err();
    assert!(matches!(error, Error::Budget { retry_after_secs } if retry_after_secs >= 59));
    assert_eq!(server.seen().len(), 1);
}

#[test]
fn a_server_that_echoes_the_token_does_not_get_it_into_the_error() {
    let body = format!("bad token {SECRET}");
    let server = FakeServer::start(vec![
        reply(403, &[], &body),
        reply(400, &[], &body),
        reply(418, &[], &body),
    ]);
    let api = api(&server);
    for _ in 0..3 {
        let error = api.send(&token(), &request(), &[], echo).unwrap_err();
        assert_clean(&error);
        assert!(error.to_string().contains("[redacted]"), "{error}");
    }
}

/// Keeps the first 200 characters, as the providers' `describe` does.
fn shortened(response: &Response) -> Error {
    let text = String::from_utf8_lossy(&response.body);
    Error::from_status(response.status, text.chars().take(200).collect())
}

#[test]
fn a_token_echoed_where_the_message_is_cut_leaves_no_part_behind() {
    let body = format!("{} {SECRET}", "x".repeat(190));
    let server = FakeServer::start(vec![reply(403, &[], &body)]);
    let api = api(&server);
    let error = api.send(&token(), &request(), &[], shortened).unwrap_err();
    let text = format!("{error} {error:?}");
    assert!(
        !text.contains("tok_api"),
        "a part of the token leaked: {text}"
    );
}

#[test]
fn no_error_variant_shows_the_token_once_redacted() {
    let leak = format!("echo {SECRET} echo");
    let all = vec![
        Error::Invalid(leak.clone()),
        Error::ConnectAgain,
        Error::MissingPermission(leak.clone()),
        Error::NotFound,
        Error::PlanLimit(leak.clone()),
        Error::RateLimited {
            retry_after_secs: 1,
        },
        Error::Budget {
            retry_after_secs: 1,
        },
        Error::Rejected(leak.clone()),
        Error::Unavailable { status: 503 },
        Error::Network(leak.clone()),
        Error::Unexpected {
            status: 500,
            message: leak.clone(),
        },
        Error::from(HttpError::Refused(leak.clone())),
        Error::from(HttpError::Network(leak)),
        Error::from(HttpError::Timeout { secs: 15 }),
        Error::from(HttpError::TooLarge {
            status: 200,
            limit: 1024,
        }),
        Error::from(HttpError::Redirected { status: 302 }),
    ];
    for error in all {
        assert_clean(&error.redacted(SECRET));
    }
}

#[test]
fn an_api_can_be_shared_across_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<Api>();
}
