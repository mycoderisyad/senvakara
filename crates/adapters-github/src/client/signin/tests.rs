use super::super::canned::{client, reply, Canned};
use super::super::lock;
use super::*;
use crate::RepoName;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CLIENT_ID: &str = "Iv23liTestClient";
const DEVICE_CODE: &str = "3584d83530557fdd1f46af8289938c8ef79f9dc5";
const ACCESS: &str = "ghu_16C7e42F292c6912E7710c838347Ae178B4a";
const REFRESH: &str = "ghr_1B4a2e77838347a7E420ce178F2E7c6912E1";
const PENDING: &str = r#"{"error":"authorization_pending"}"#;

fn device_body() -> String {
    format!(
        r#"{{"device_code":"{DEVICE_CODE}","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}}"#
    )
}

fn tokens_body() -> String {
    format!(
        r#"{{"access_token":"{ACCESS}","expires_in":28800,"refresh_token":"{REFRESH}","refresh_token_expires_in":15897600,"token_type":"bearer"}}"#
    )
}

/// A client that has already been handed a device code.
fn started(replies: Vec<Result<Response, Error>>) -> (Client, Arc<Canned>, DeviceCode) {
    let mut all = vec![reply(200, &[], &device_body())];
    all.extend(replies);
    let (client, canned) = client(all);
    let code = client.device_code(CLIENT_ID).unwrap();
    (client, canned, code)
}

/// Fails the test when any secret in play shows up in `text`.
fn assert_no_secret(text: &str) {
    for secret in [
        DEVICE_CODE,
        ACCESS,
        REFRESH,
        "device_code=",
        "refresh_token=",
    ] {
        assert!(!text.contains(secret), "a secret leaked: {text}");
    }
}

fn clean(error: Error) -> Error {
    assert_no_secret(&format!("{error} {error:?}"));
    error
}

#[test]
fn the_device_code_request_is_a_plain_form_post_to_github() {
    let (_client, canned, code) = started(vec![]);
    assert_eq!(code.user_code, "WDJB-MJHT");
    let seen = lock(&canned.seen);
    assert_eq!(seen[0].method, Method::Post);
    assert_eq!(seen[0].url, "https://github.com/login/device/code");
    assert_eq!(seen[0].header("accept"), Some("application/json"));
    assert_eq!(
        seen[0].header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(seen[0].header("authorization"), None);
    assert_eq!(seen[0].header("if-none-match"), None);
    assert_eq!(seen[0].header("x-github-api-version"), None);
    assert_eq!(seen[0].headers.len(), 2);
    assert_eq!(seen[0].body.as_deref(), Some("client_id=Iv23liTestClient"));
    assert_eq!(seen[0].max_body, 64 * 1024);
}

#[test]
fn a_poll_sends_the_device_code_and_the_device_grant() {
    let (client, canned, mut code) = started(vec![reply(200, &[], PENDING)]);
    assert_eq!(
        client.poll_device(CLIENT_ID, &mut code),
        Ok(Poll::Pending { interval_secs: 5 })
    );
    let seen = lock(&canned.seen);
    assert_eq!(seen[1].method, Method::Post);
    assert_eq!(seen[1].url, "https://github.com/login/oauth/access_token");
    assert_eq!(seen[1].header("authorization"), None);
    assert_eq!(
        seen[1].body.as_deref(),
        Some(
            "client_id=Iv23liTestClient&device_code=3584d83530557fdd1f46af8289938c8ef79f9dc5&grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"
        )
    );
}

#[test]
fn slow_downs_keep_growing_the_interval_stored_in_the_code() {
    let (client, _, mut code) = started(vec![
        reply(200, &[], r#"{"error":"slow_down"}"#),
        reply(200, &[], r#"{"error":"slow_down","interval":10}"#),
        reply(200, &[], PENDING),
    ]);
    assert_eq!(
        client.poll_device(CLIENT_ID, &mut code),
        Ok(Poll::Pending { interval_secs: 10 })
    );
    assert_eq!(code.interval_secs, 10);
    assert_eq!(
        client.poll_device(CLIENT_ID, &mut code),
        Ok(Poll::Pending { interval_secs: 15 })
    );
    assert_eq!(
        client.poll_device(CLIENT_ID, &mut code),
        Ok(Poll::Pending { interval_secs: 15 })
    );
    assert_eq!(code.interval_secs, 15);
}

#[test]
fn an_approved_poll_hands_back_the_tokens() {
    let (client, _, mut code) = started(vec![reply(200, &[], &tokens_body())]);
    let Ok(Poll::Done(tokens)) = client.poll_device(CLIENT_ID, &mut code) else {
        panic!("not done");
    };
    assert_eq!(tokens.access, ACCESS);
    assert_eq!(tokens.refresh.as_deref(), Some(REFRESH));
    assert_no_secret(&format!("{tokens:?}"));
}

#[test]
fn a_refresh_sends_the_refresh_grant_without_a_secret() {
    let (client, canned) = client(vec![reply(200, &[], &tokens_body())]);
    let tokens = client.refresh(CLIENT_ID, REFRESH).unwrap();
    assert_eq!(tokens.expires_in_secs, Some(28_800));
    let seen = lock(&canned.seen);
    assert_eq!(seen[0].url, "https://github.com/login/oauth/access_token");
    assert_eq!(seen[0].header("authorization"), None);
    assert_eq!(
        seen[0].body.as_deref(),
        Some(
            "client_id=Iv23liTestClient&grant_type=refresh_token&refresh_token=ghr_1B4a2e77838347a7E420ce178F2E7c6912E1"
        )
    );
}

#[test]
fn a_refused_refresh_asks_to_sign_in_again() {
    let (client, _) = client(vec![reply(
        200,
        &[],
        r#"{"error":"bad_refresh_token","error_description":"The refresh token passed is incorrect or expired."}"#,
    )]);
    assert_eq!(
        client.refresh(CLIENT_ID, REFRESH).map_err(clean),
        Err(Error::SignInAgain("bad_refresh_token".into()))
    );
}

#[test]
fn bad_input_is_refused_before_anything_is_sent() {
    let (client, canned) = client(vec![]);
    for id in ["", "a b", "a&device_code=x", "x\n"] {
        assert!(matches!(client.device_code(id), Err(Error::Invalid(_))));
        assert!(matches!(
            client.refresh(id, REFRESH).map_err(clean),
            Err(Error::Invalid(_))
        ));
    }
    for token in ["", "two words", "line\nbreak"] {
        assert!(matches!(
            client.refresh(CLIENT_ID, token),
            Err(Error::Invalid(_))
        ));
    }
    assert!(lock(&canned.seen).is_empty());
}

#[test]
fn a_429_ends_the_call_but_is_not_remembered() {
    let (client, canned, mut code) = started(vec![
        reply(429, &[("retry-after", "30")], "{}"),
        reply(200, &[], PENDING),
    ]);
    assert_eq!(
        client.poll_device(CLIENT_ID, &mut code),
        Err(Error::RateLimited {
            retry_after_secs: 30
        })
    );
    assert!(client.poll_device(CLIENT_ID, &mut code).is_ok());
    assert_eq!(lock(&canned.seen).len(), 3);
}

#[test]
fn a_remembered_api_rate_limit_does_not_block_sign_in() {
    let (client, canned) = client(vec![reply(200, &[], &device_body())]);
    *lock(&client.blocked_until) = Instant::now().checked_add(Duration::from_secs(600));
    let repo = RepoName::parse("octo-org/site").unwrap();
    assert!(matches!(
        client.repo("test-token", &repo),
        Err(Error::RateLimited { .. })
    ));
    assert!(client.device_code(CLIENT_ID).is_ok());
    assert_eq!(lock(&canned.seen).len(), 1);
}

#[test]
fn a_sign_in_answer_over_64_kib_is_refused() {
    let huge = format!(r#"{{"error":"{}"}}"#, "x".repeat(64 * 1024));
    let (client, _) = client(vec![reply(200, &[], &huge)]);
    let error = client.device_code(CLIENT_ID).unwrap_err();
    assert!(
        matches!(&error, Error::Unexpected { message, .. } if message.contains("64 KiB")),
        "{error:?}"
    );
}

#[test]
fn secrets_echoed_by_the_network_or_github_are_blanked_out() {
    let (polling, _, mut code) = started(vec![
        Err(Error::Network(format!(
            "refused while sending {DEVICE_CODE}"
        ))),
        reply(500, &[], &format!("echo {DEVICE_CODE}")),
    ]);
    assert_eq!(
        clean(polling.poll_device(CLIENT_ID, &mut code).unwrap_err()),
        Error::Network("refused while sending [redacted]".into())
    );
    clean(polling.poll_device(CLIENT_ID, &mut code).unwrap_err());

    let body = format!("client_id={CLIENT_ID}&grant_type=refresh_token&refresh_token={REFRESH}");
    let (renewing, _) = client(vec![
        Err(Error::Network(format!("sent {body}"))),
        Err(Error::Unexpected {
            status: 400,
            message: format!("bad {REFRESH}"),
        }),
    ]);
    assert_eq!(
        clean(renewing.refresh(CLIENT_ID, REFRESH).unwrap_err()),
        Error::Network("sent [redacted]".into())
    );
    clean(renewing.refresh(CLIENT_ID, REFRESH).unwrap_err());
    assert_no_secret(&format!("{code:?} {polling:?} {renewing:?}"));
}

#[test]
fn the_transport_is_never_reached_with_a_url_outside_the_allowed_set() {
    let (client, canned) = client(vec![]);
    for (method, url) in [
        (Method::Get, "https://evil.example/user"),
        (Method::Post, "https://github.com/login/oauth/authorize"),
        (Method::Get, "https://github.com/login/device/code"),
        (Method::Get, "http://api.github.com/user"),
        (Method::Get, "https://api.github.com.evil.example/user"),
    ] {
        let result = client.exchange(&HttpRequest {
            method,
            url,
            headers: Vec::new(),
            body: None,
            token: None,
            max_body: 1024,
        });
        assert!(matches!(result, Err(Error::Invalid(_))), "{url}");
    }
    assert!(lock(&canned.seen).is_empty());
}
