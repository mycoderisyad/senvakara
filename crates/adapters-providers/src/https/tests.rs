//! The client's rules end to end against the fake server on 127.0.0.1.

use super::fake::{reply, FakeServer, Reply};
use super::*;

const SECRET: &str = "tok_fake-secret-99";

fn token() -> Token {
    Token::new(SECRET.into()).unwrap()
}

fn client(server: &FakeServer) -> Https {
    Https::for_fake_server(server.base.clone(), Duration::from_millis(800))
}

fn assert_clean(error: &HttpError) {
    let text = format!("{error} {error:?}");
    assert!(!text.contains(SECRET), "the token leaked: {text}");
}

#[test]
fn the_token_travels_only_in_the_authorization_header() {
    let server = FakeServer::start(vec![reply(200, &[("x-other", "1")], "{}")]);
    let request = Request::get(Host::Vercel, "/v2/user?teamId=team_1").unwrap();
    let response = client(&server).send(&request, Some(&token())).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"{}");
    assert!(response.header("x-other").is_none(), "unwanted header kept");
    let seen = server.seen();
    let head = seen[0].to_ascii_lowercase();
    assert!(head.starts_with("get /v2/user?teamid=team_1 http/1.1\r\n"));
    assert!(head.contains(&format!(
        "authorization: bearer {}\r\n",
        SECRET.to_ascii_lowercase()
    )));
    assert_eq!(head.matches(&SECRET.to_ascii_lowercase()).count(), 1);
    assert!(head.contains("user-agent: senvakara/"));
}

#[test]
fn without_a_token_no_authorization_header_is_sent() {
    let server = FakeServer::start(vec![reply(200, &[], "")]);
    let request = Request::post(
        Host::GitHubSignIn,
        "/login/device/code",
        "application/x-www-form-urlencoded",
        "client_id=abc".into(),
    )
    .unwrap();
    client(&server).send(&request, None).unwrap();
    let head = server.seen()[0].to_ascii_lowercase();
    assert!(!head.contains("authorization"));
    assert!(head.contains("content-type: application/x-www-form-urlencoded"));
    assert!(head.ends_with("client_id=abc"));
}

#[test]
fn a_redirect_fails_closed_and_is_not_followed() {
    let server = FakeServer::start(vec![
        reply(302, &[("location", "http://127.0.0.1:9/elsewhere")], ""),
        reply(200, &[], "followed"),
    ]);
    let request = Request::get(Host::Supabase, "/v1/projects").unwrap();
    let error = client(&server).send(&request, Some(&token())).unwrap_err();
    assert_eq!(error, HttpError::Redirected { status: 302 });
    assert_clean(&error);
    assert_eq!(server.seen().len(), 1);
}

#[test]
fn a_304_is_a_response_not_a_redirect() {
    let server = FakeServer::start(vec![reply(304, &[("etag", "\"a\"")], "")]);
    let request = Request::get(Host::GitHubApi, "/user").unwrap();
    let response = client(&server).send(&request, Some(&token())).unwrap();
    assert_eq!(
        (response.status, response.header("etag")),
        (304, Some("\"a\""))
    );
}

#[test]
fn an_oversized_answer_fails_closed() {
    let body = "x".repeat(2048);
    let server = FakeServer::start(vec![reply(200, &[], &body)]);
    let request = Request::get(Host::Vercel, "/v2/user")
        .unwrap()
        .max_body(1024);
    let error = client(&server).send(&request, Some(&token())).unwrap_err();
    assert_eq!(
        error,
        HttpError::TooLarge {
            status: 200,
            limit: 1024
        }
    );
}

#[test]
fn a_silent_server_times_out() {
    let server = FakeServer::start(vec![Reply::Silent(Duration::from_secs(3))]);
    let request = Request::get(Host::Cloudflare, "/client/v4/user/tokens/verify").unwrap();
    let error = client(&server).send(&request, Some(&token())).unwrap_err();
    assert!(matches!(error, HttpError::Timeout { .. }), "{error:?}");
    assert_clean(&error);
}

#[test]
fn a_stream_keeps_the_whole_lines_that_arrived_before_its_window_closed() {
    // A Content-Length longer than what is sent keeps the stream open.
    let raw = "HTTP/1.1 200 OK\r\ncontent-length: 1000\r\n\r\n{\"a\":1}\n{\"a\":2}\n{\"a\"";
    let server = FakeServer::start(vec![Reply::Hold(
        raw.as_bytes().to_vec(),
        Duration::from_secs(3),
    )]);
    let request = Request::get(Host::Vercel, "/v1/projects/p/deployments/d/runtime-logs")
        .unwrap()
        .stream(Duration::from_millis(400));
    let response = client(&server).send(&request, Some(&token())).unwrap();
    assert_eq!(response.body, b"{\"a\":1}\n{\"a\":2}\n");
    assert!(response.cut);
}

#[test]
fn a_whole_read_that_runs_out_of_time_mid_body_fails_closed() {
    let raw = "HTTP/1.1 200 OK\r\ncontent-length: 1000\r\n\r\n{\"a\":1}\n";
    let server = FakeServer::start(vec![Reply::Hold(
        raw.as_bytes().to_vec(),
        Duration::from_secs(3),
    )]);
    let request = Request::get(Host::Vercel, "/v2/user").unwrap();
    let error = client(&server).send(&request, Some(&token())).unwrap_err();
    assert!(matches!(error, HttpError::Timeout { .. }), "{error:?}");
}

#[test]
fn a_rate_limited_answer_carries_its_wait_and_headers() {
    let server = FakeServer::start(vec![reply(
        429,
        &[("retry-after", "30"), ("x-ratelimit-remaining", "0")],
        "{}",
    )]);
    let request = Request::get(Host::Vercel, "/v2/user").unwrap();
    let response = client(&server).send(&request, Some(&token())).unwrap();
    assert_eq!(response.status, 429);
    assert_eq!(response.retry_after_secs(), Some(30));
    assert_eq!(response.header("x-ratelimit-remaining"), Some("0"));
}

#[test]
fn a_request_for_a_path_that_leaves_the_host_cannot_be_built() {
    let server = FakeServer::start(vec![]);
    for path in [
        "@127.0.0.1/x",
        "//127.0.0.1/x",
        "/a/../../b",
        "http://evil.example/",
    ] {
        assert!(matches!(
            Request::get(Host::Vercel, path),
            Err(HttpError::Refused(_))
        ));
    }
    assert!(server.seen().is_empty());
}

#[test]
fn the_client_owns_the_authorization_header_and_refuses_bad_values() {
    let request = Request::get(Host::Vercel, "/v2/user").unwrap();
    for name in ["authorization", "host", "cookie", "Accept"] {
        assert!(request.clone().header(name, "x").is_err(), "{name}");
    }
    assert!(request.clone().header("accept", "a\r\nx: y").is_err());
    assert!(request.header("accept", "application/json").is_ok());
}

#[test]
fn every_url_is_https_on_its_host() {
    for host in Host::ALL {
        let path = match host {
            Host::GitHubSignIn => "/login/device/code",
            Host::Cloudflare => "/client/v4/accounts",
            _ => "/x",
        };
        let request = Request::new(Method::Post, host, path.into(), None).unwrap();
        assert_eq!(request.url(), format!("https://{}{path}", host.name()));
    }
}

#[test]
fn the_real_client_refuses_plain_http() {
    // Https::new is https only; a test cannot point it elsewhere, so this
    // checks the only URL form it builds.
    let request = Request::get(Host::Supabase, "/v1/projects").unwrap();
    assert!(request.url().starts_with("https://api.supabase.com/"));
    assert!(!format!("{request:?}").contains("body"));
}

#[test]
fn a_network_error_never_holds_the_token() {
    // Nothing listens on port 9 of loopback on a test machine.
    let https = Https::for_fake_server("http://127.0.0.1:9".into(), Duration::from_millis(500));
    let request = Request::get(Host::Vercel, "/v2/user").unwrap();
    let error = https.send(&request, Some(&token())).unwrap_err();
    assert_clean(&error);
}

#[test]
fn the_client_can_be_shared_across_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<Https>();
    shareable::<Token>();
}
