use super::canned::{client, reply};
use super::*;
use crate::RunState;

const TOKEN: &str = "test-token-123";
const OTHER_TOKEN: &str = "other-test-token";
const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
const REPO_BODY: &str = r#"{"full_name":"octo-org/site","private":true,"default_branch":"main"}"#;

fn repo() -> RepoName {
    RepoName::parse("octo-org/site").unwrap()
}

/// Fails the test when the token shows up in the error's Display or Debug.
fn clean(error: Error) -> Error {
    let text = format!("{error} {error:?}");
    assert!(!text.contains(TOKEN), "the token leaked: {text}");
    assert!(!text.contains("test-token"), "the token leaked: {text}");
    error
}

fn key_list(keys: &[(u64, &str, bool)]) -> String {
    let items: Vec<String> = keys
        .iter()
        .map(|(id, key, read_only)| {
            format!(r#"{{"id":{id},"key":"{key}","title":"k{id}","read_only":{read_only}}}"#)
        })
        .collect();
    format!("[{}]", items.join(","))
}

#[test]
fn every_call_sends_the_token_version_and_accept_headers_to_the_api_host() {
    let (client, canned) = client(vec![reply(200, &[], REPO_BODY)]);
    let repo_info = client.repo(TOKEN, &repo()).unwrap();
    assert_eq!(repo_info.default_branch, "main");
    let seen = lock(&canned.seen);
    assert_eq!(seen[0].method, Method::Get);
    assert_eq!(seen[0].url, "https://api.github.com/repos/octo-org/site");
    assert_eq!(
        seen[0].header("authorization"),
        Some("Bearer test-token-123")
    );
    assert_eq!(
        seen[0].header("accept"),
        Some("application/vnd.github+json")
    );
    assert_eq!(seen[0].header("x-github-api-version"), Some("2022-11-28"));
    assert_eq!(seen[0].header("if-none-match"), None);
    assert_eq!(seen[0].body, None);
}

#[test]
fn the_head_request_carries_the_encoded_branch() {
    let sha = "b".repeat(40);
    let body =
        format!(r#"[{{"sha":"{sha}","commit":{{"message":"Ship","author":{{"date":"d"}}}}}}]"#);
    let (client, canned) = client(vec![reply(200, &[], &body)]);
    let commit = client.head(TOKEN, &repo(), "release/1.2").unwrap();
    assert_eq!(commit.sha, sha);
    assert_eq!(
        lock(&canned.seen)[0].url,
        "https://api.github.com/repos/octo-org/site/commits?sha=release%2F1.2&per_page=1"
    );
}

#[test]
fn a_bad_branch_or_token_is_refused_before_anything_is_sent() {
    let (client, canned) = client(vec![]);
    for branch in ["../..", "a b", "-x", "main\n", ""] {
        assert!(matches!(
            client.head(TOKEN, &repo(), branch),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            client.latest_run(TOKEN, &repo(), branch),
            Err(Error::Invalid(_))
        ));
    }
    for token in ["", "two words", "line\nbreak", "caf\u{e9}"] {
        assert!(matches!(
            client.repo(token, &repo()).map_err(clean),
            Err(Error::Invalid(_))
        ));
    }
    assert!(lock(&canned.seen).is_empty());
}

#[test]
fn statuses_reach_the_caller_as_their_errors() {
    let message = r#"{"message":"Nope"}"#;
    let (client, _) = client(vec![
        reply(401, &[], message),
        reply(403, &[("x-ratelimit-remaining", "4999")], message),
        reply(404, &[], message),
        reply(422, &[], message),
        reply(500, &[], message),
    ]);
    let next = || clean(client.repo(TOKEN, &repo()).unwrap_err());
    assert_eq!(next(), Error::Unauthorized);
    assert_eq!(next(), Error::Forbidden("Nope".into()));
    let not_found = next();
    assert_eq!(not_found, Error::NotFound);
    assert!(not_found
        .to_string()
        .contains("not found, or the token has no access to it"));
    assert_eq!(next(), Error::Rejected("Nope".into()));
    assert_eq!(
        next(),
        Error::Unexpected {
            status: 500,
            message: "Nope".into()
        }
    );
}

#[test]
fn a_rate_limit_is_remembered_and_later_calls_skip_the_network() {
    let (client, canned) = client(vec![
        reply(
            403,
            &[("x-ratelimit-remaining", "0"), ("retry-after", "120")],
            "{}",
        ),
        reply(200, &[], REPO_BODY),
    ]);
    assert_eq!(
        client.repo(TOKEN, &repo()),
        Err(Error::RateLimited {
            retry_after_secs: 120
        })
    );
    let again = clean(client.head(TOKEN, &repo(), "main").unwrap_err());
    let Error::RateLimited { retry_after_secs } = again else {
        panic!("not rate limited: {again:?}");
    };
    assert!((119..=120).contains(&retry_after_secs));
    assert_eq!(lock(&canned.seen).len(), 1);

    // Once the wait is over, calls reach GitHub again.
    *lock(&client.blocked_until) = Some(Instant::now());
    assert!(client.repo(TOKEN, &repo()).is_ok());
    assert_eq!(lock(&canned.seen).len(), 2);
}

#[test]
fn a_second_get_is_conditional_and_a_304_returns_the_cached_answer() {
    let etag = [("etag", "W/\"abc\"")];
    let (client, canned) = client(vec![
        reply(200, &etag, REPO_BODY),
        reply(304, &[], ""),
        reply(200, &[], REPO_BODY),
    ]);
    let first = client.repo(TOKEN, &repo()).unwrap();
    let second = client.repo(TOKEN, &repo()).unwrap();
    assert_eq!(first, second);
    // Another token must not see, or revalidate, the first token's answer.
    client.repo(OTHER_TOKEN, &repo()).unwrap();
    let seen = lock(&canned.seen);
    assert_eq!(seen[0].header("if-none-match"), None);
    assert_eq!(seen[1].header("if-none-match"), Some("W/\"abc\""));
    assert_eq!(seen[2].header("if-none-match"), None);
}

#[test]
fn a_304_with_nothing_cached_is_unexpected() {
    let (client, _) = client(vec![reply(304, &[], "")]);
    assert!(matches!(
        client.repo(TOKEN, &repo()).map_err(clean),
        Err(Error::Unexpected { status: 304, .. })
    ));
}

#[test]
fn an_oversized_or_malformed_body_is_unexpected() {
    let huge = "x".repeat(MAX_BODY_BYTES + 1);
    let (client, _) = client(vec![reply(200, &[], &huge), reply(200, &[], "{\"full_")]);
    let too_big = clean(client.repo(TOKEN, &repo()).unwrap_err());
    assert_eq!(too_big, wire::too_large(200, MAX_BODY_BYTES));
    assert!(too_big.to_string().contains("larger than 1 MiB"));
    assert!(matches!(
        client.repo(TOKEN, &repo()).map_err(clean),
        Err(Error::Unexpected { status: 200, .. })
    ));
}

#[test]
fn the_token_is_blanked_out_of_errors_that_echo_it() {
    let echo = format!(r#"{{"message":"bad token {TOKEN}"}}"#);
    let (client, _) = client(vec![
        Err(Error::Network(format!("io: refused for {TOKEN}"))),
        reply(422, &[], &echo),
    ]);
    assert_eq!(
        clean(client.repo(TOKEN, &repo()).unwrap_err()),
        Error::Network("io: refused for [redacted]".into())
    );
    assert_eq!(
        clean(client.repo(TOKEN, &repo()).unwrap_err()),
        Error::Rejected("bad token [redacted]".into())
    );
    assert!(!format!("{client:?}").contains(TOKEN));
}

#[test]
fn a_token_echoed_where_the_message_is_cut_leaves_no_part_behind() {
    let echo = format!(r#"{{"message":"{} {TOKEN}"}}"#, "x".repeat(190));
    let (client, _) = client(vec![reply(422, &[], &echo)]);
    let error = client.repo(TOKEN, &repo()).unwrap_err();
    let text = format!("{error} {error:?}");
    assert!(
        !text.contains("test-to"),
        "a part of the token leaked: {text}"
    );
}

#[test]
fn the_latest_run_is_read_or_absent() {
    let runs = r#"{"total_count":1,"workflow_runs":[{"name":"CI","status":"in_progress","conclusion":null,"html_url":"https://github.com/octo-org/site/actions/runs/9"}]}"#;
    let (client, canned) = client(vec![
        reply(200, &[], runs),
        reply(200, &[], r#"{"total_count":0,"workflow_runs":[]}"#),
    ]);
    let run = client.latest_run(TOKEN, &repo(), "main").unwrap().unwrap();
    assert_eq!(run.state, RunState::Running);
    assert_eq!(client.latest_run(TOKEN, &repo(), "dev"), Ok(None));
    assert_eq!(
        lock(&canned.seen)[0].url,
        "https://api.github.com/repos/octo-org/site/actions/runs?branch=main&per_page=1"
    );
}

#[test]
fn an_existing_read_only_key_is_reused_without_a_post() {
    let listed = key_list(&[(3, "ssh-rsa AAAAB3", true), (4, KEY, true)]);
    let (client, canned) = client(vec![reply(200, &[], &listed)]);
    let (key, added) = client
        .ensure_deploy_key(TOKEN, &repo(), "senvakara", &format!("{KEY} me@pc"))
        .unwrap();
    assert_eq!((key.id, added), (4, false));
    let seen = lock(&canned.seen);
    assert_eq!(seen.len(), 1);
    assert!(seen.iter().all(|request| request.method == Method::Get));
}

#[test]
fn an_absent_key_is_posted_read_only_without_its_comment() {
    let created = format!(r#"{{"id":9,"key":"{KEY}","title":"senvakara","read_only":true}}"#);
    let (client, canned) = client(vec![reply(200, &[], "[]"), reply(201, &[], &created)]);
    let (key, added) = client
        .ensure_deploy_key(TOKEN, &repo(), "senvakara", &format!("{KEY} me@pc"))
        .unwrap();
    assert_eq!((key.id, added), (9, true));
    let seen = lock(&canned.seen);
    let post = &seen[1];
    assert_eq!(post.method, Method::Post);
    assert_eq!(post.url, "https://api.github.com/repos/octo-org/site/keys");
    assert_eq!(post.header("content-type"), Some("application/json"));
    let body: serde_json::Value = serde_json::from_str(post.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "title": "senvakara", "key": KEY, "read_only": true })
    );
}

#[test]
fn a_writable_copy_of_the_key_is_an_error_and_nothing_is_posted() {
    let listed = key_list(&[(4, KEY, false)]);
    let (client, canned) = client(vec![reply(200, &[], &listed)]);
    let error = client
        .ensure_deploy_key(TOKEN, &repo(), "senvakara", KEY)
        .unwrap_err();
    assert!(matches!(clean(error), Error::Invalid(text) if text.contains("write access")));
    assert_eq!(lock(&canned.seen).len(), 1);
}

#[test]
fn a_key_that_is_not_one_ed25519_line_is_invalid_and_nothing_is_sent() {
    let (client, canned) = client(vec![]);
    for key in [
        "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQ== me",
        format!("{KEY}\n{KEY}").as_str(),
    ] {
        assert!(matches!(
            client
                .ensure_deploy_key(TOKEN, &repo(), "t", key)
                .map_err(clean),
            Err(Error::Invalid(_))
        ));
    }
    assert!(matches!(
        client.ensure_deploy_key(TOKEN, &repo(), "two\nlines", KEY),
        Err(Error::Invalid(_))
    ));
    assert!(lock(&canned.seen).is_empty());
}

#[test]
fn deploy_keys_follow_full_pages_and_stop_at_a_short_one() {
    let full: Vec<(u64, &str, bool)> = (1..=100).map(|id| (id, "ssh-rsa AAAAB3", true)).collect();
    let (client, canned) = client(vec![
        reply(200, &[], &key_list(&full)),
        reply(200, &[], &key_list(&[(101, KEY, true)])),
    ]);
    let keys = client.deploy_keys(TOKEN, &repo()).unwrap();
    assert_eq!(keys.len(), 101);
    let seen = lock(&canned.seen);
    assert!(seen[0].url.ends_with("/keys?per_page=100&page=1"));
    assert!(seen[1].url.ends_with("/keys?per_page=100&page=2"));
}

#[test]
fn a_deploy_key_refusal_names_the_administration_permission() {
    let message = r#"{"message":"Resource not accessible by personal access token"}"#;
    let (client, _) = client(vec![reply(403, &[], message), reply(404, &[], message)]);
    for _ in 0..2 {
        let error = clean(client.deploy_keys(TOKEN, &repo()).unwrap_err());
        let Error::Forbidden(text) = &error else {
            panic!("not forbidden: {error:?}");
        };
        assert!(text.contains("Administration permission"), "{text}");
    }
}

#[test]
fn a_client_can_be_shared_across_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<Client>();
}
