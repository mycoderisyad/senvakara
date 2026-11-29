use super::*;

fn response(status: u16, headers: &[(&str, &str)], body: &str) -> Response {
    Response {
        status,
        headers: headers
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        body: body.as_bytes().to_vec(),
    }
}

fn repo() -> RepoName {
    RepoName::parse("octo-org/site").unwrap()
}

#[test]
fn requests_put_the_branch_in_the_query_percent_encoded() {
    let request = head(&repo(), "release/1.2&x=#");
    assert_eq!(request.method, Method::Get);
    assert_eq!(
        request.path,
        "/repos/octo-org/site/commits?sha=release%2F1.2%26x%3D%23&per_page=1"
    );
    assert_eq!(
        latest_run(&repo(), "feat/a b").path,
        "/repos/octo-org/site/actions/runs?branch=feat%2Fa%20b&per_page=1"
    );
    assert_eq!(
        deploy_keys(&repo(), 3).path,
        "/repos/octo-org/site/keys?per_page=100&page=3"
    );
}

#[test]
fn adding_a_key_posts_it_read_only_as_json() {
    let request = add_deploy_key(&repo(), "say \"hi\"", "ssh-ed25519 AAAA");
    assert_eq!(request.method, Method::Post);
    assert_eq!(request.path, "/repos/octo-org/site/keys");
    let body: serde_json::Value = serde_json::from_str(request.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "title": "say \"hi\"", "key": "ssh-ed25519 AAAA", "read_only": true })
    );
}

#[test]
fn each_status_maps_to_its_error() {
    let body = r#"{"message":"Bad things"}"#;
    assert_eq!(check_status(&response(200, &[], body)), Ok(()));
    assert_eq!(check_status(&response(201, &[], body)), Ok(()));
    assert_eq!(
        check_status(&response(401, &[], body)),
        Err(Error::Unauthorized)
    );
    assert_eq!(
        check_status(&response(403, &[], body)),
        Err(Error::Forbidden("Bad things".into()))
    );
    assert_eq!(
        check_status(&response(404, &[], body)),
        Err(Error::NotFound)
    );
    assert_eq!(
        check_status(&response(422, &[], body)),
        Err(Error::Rejected("Bad things".into()))
    );
    assert_eq!(
        check_status(&response(502, &[], "<html>")),
        Err(Error::Unexpected {
            status: 502,
            message: "no reason given".into()
        })
    );
}

#[test]
fn the_not_found_text_says_the_token_may_have_no_access() {
    let text = Error::NotFound.to_string();
    assert!(
        text.contains("not found, or the token has no access to it"),
        "{text}"
    );
}

#[test]
fn messages_from_github_become_one_short_clean_line() {
    let long = "x".repeat(500);
    let flip = '\u{202e}';
    let body = format!(r#"{{"message":"line one\nline\u0007 two {flip}{long}"}}"#);
    let Err(Error::Rejected(message)) = check_status(&response(422, &[], &body)) else {
        panic!("not rejected");
    };
    assert!(message.starts_with("line one line two x"), "{message}");
    assert_eq!(message.chars().count(), 200);
    assert!(!message.chars().any(|c| c.is_control() || c == '\u{202e}'));
}

#[test]
fn a_rate_limit_is_read_from_retry_after_then_reset_then_a_default() {
    let now = 1_000_000;
    let exhausted = [
        ("x-ratelimit-remaining", "0"),
        ("x-ratelimit-reset", "1000090"),
    ];
    assert_eq!(
        rate_limit_wait(&response(403, &exhausted, ""), now),
        Some(90)
    );
    let retry = [("retry-after", "30"), ("x-ratelimit-reset", "1000090")];
    assert_eq!(rate_limit_wait(&response(403, &retry, ""), now), Some(30));
    assert_eq!(rate_limit_wait(&response(429, &[], ""), now), Some(60));
    assert_eq!(
        rate_limit_wait(&response(403, &[("x-ratelimit-remaining", "0")], ""), now),
        Some(60)
    );
    // A reset in the past, or far ahead, is kept within 1 s to 1 h.
    let past = [("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "5")];
    assert_eq!(rate_limit_wait(&response(403, &past, ""), now), Some(1));
    assert_eq!(
        rate_limit_wait(&response(429, &[("retry-after", "999999")], ""), now),
        Some(3600)
    );
}

#[test]
fn a_plain_refusal_or_a_success_is_not_a_rate_limit() {
    let left = [("x-ratelimit-remaining", "12")];
    assert_eq!(rate_limit_wait(&response(403, &left, ""), 0), None);
    assert_eq!(rate_limit_wait(&response(403, &[], ""), 0), None);
    let zero = [("x-ratelimit-remaining", "0")];
    assert_eq!(rate_limit_wait(&response(200, &zero, ""), 0), None);
}

#[test]
fn run_states_follow_status_and_conclusion() {
    assert_eq!(run_state("completed", Some("success")), RunState::Passed);
    assert_eq!(
        run_state("completed", Some("failure")),
        RunState::Failed("failure".into())
    );
    assert_eq!(
        run_state("completed", Some("cancelled")),
        RunState::Failed("cancelled".into())
    );
    assert_eq!(
        run_state("completed", None),
        RunState::Failed("unknown".into())
    );
    assert_eq!(run_state("in_progress", None), RunState::Running);
    for status in ["queued", "requested", "waiting", "pending"] {
        assert_eq!(run_state(status, None), RunState::Queued, "{status}");
    }
    assert_eq!(run_state("weird", None), RunState::Other("weird".into()));
}

#[test]
fn a_run_keeps_its_page_only_when_it_is_on_github() {
    let body = |url: &str| {
        format!(
            r#"{{"total_count":1,"workflow_runs":[{{"name":"Build","status":"completed","conclusion":"success","html_url":"{url}"}}]}}"#
        )
    };
    let run = parse_latest_run(&response(
        200,
        &[],
        &body("https://github.com/o/r/actions/runs/1"),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(run.name, "Build");
    assert_eq!(run.state, RunState::Passed);
    assert_eq!(run.url, "https://github.com/o/r/actions/runs/1");
    for url in [
        "http://github.com/o/r",
        "https://github.com.evil.example/x",
        "javascript:alert(1)",
        "https://github.com/o r",
    ] {
        let run = parse_latest_run(&response(200, &[], &body(url)))
            .unwrap()
            .unwrap();
        assert_eq!(run.url, "", "{url}");
    }
}

#[test]
fn a_repository_without_runs_has_no_latest_run() {
    let body = r#"{"total_count":0,"workflow_runs":[]}"#;
    assert_eq!(parse_latest_run(&response(200, &[], body)), Ok(None));
}

#[test]
fn the_head_commit_keeps_the_first_line_and_rejects_a_bad_sha() {
    let sha = "a".repeat(40);
    let body = format!(
        r#"[{{"sha":"{sha}","commit":{{"message":"Fix it\n\nLong story","author":{{"date":"2026-11-01T10:00:00Z"}}}}}}]"#
    );
    let commit = parse_head(&response(200, &[], &body)).unwrap();
    assert_eq!(commit.sha, sha);
    assert_eq!(commit.message, "Fix it");
    assert_eq!(commit.date.as_deref(), Some("2026-11-01T10:00:00Z"));

    let sha256 = "0123456789abcdef".repeat(4);
    let body = format!(r#"[{{"sha":"{sha256}","commit":{{"message":null,"author":null}}}}]"#);
    let commit = parse_head(&response(200, &[], &body)).unwrap();
    assert_eq!((commit.message.as_str(), commit.date), ("", None));

    for bad in ["abc", "g".repeat(40).as_str(), "a".repeat(41).as_str()] {
        let body = format!(r#"[{{"sha":"{bad}","commit":{{}}}}]"#);
        assert!(
            matches!(
                parse_head(&response(200, &[], &body)),
                Err(Error::Unexpected { status: 200, .. })
            ),
            "{bad}"
        );
    }
    assert!(parse_head(&response(200, &[], "[]")).is_err());
}

#[test]
fn malformed_json_is_an_unexpected_answer() {
    for body in ["", "{", "[]", r#"{"full_name":1}"#, "null"] {
        assert!(
            matches!(
                parse_repo(&response(200, &[], body)),
                Err(Error::Unexpected { status: 200, .. })
            ),
            "{body:?}"
        );
    }
    assert!(parse_deploy_keys(&response(200, &[], r#"{"id":1}"#)).is_err());
}

#[test]
fn repository_and_key_fields_are_read() {
    let body = r#"{"full_name":"octo-org/site","private":true,"default_branch":"main","extra":1}"#;
    assert_eq!(
        parse_repo(&response(200, &[], body)),
        Ok(Repo {
            full_name: "octo-org/site".into(),
            private: true,
            default_branch: "main".into(),
        })
    );
    let body = r#"[{"id":7,"key":"ssh-ed25519 AAAA","title":"ci","read_only":false}]"#;
    assert_eq!(
        parse_deploy_keys(&response(200, &[], body)),
        Ok(vec![DeployKey {
            id: 7,
            title: "ci".into(),
            key: "ssh-ed25519 AAAA".into(),
            read_only: false,
        }])
    );
}
