//! Fixtures are written from the examples and schemas on Vercel's REST API
//! pages (read 2026-12-11), not from a live account; each names its page.
//! The rendered examples print numbers and flags as strings, which some
//! fixtures keep on purpose.

use super::*;
use crate::https::fake::{reply, FakeServer};
use crate::model::{DeployState, Level};

const SECRET: &str = "vcp_fake-token-1";

/// https://vercel.com/docs/rest-api/user/get-the-user (example, trimmed)
const USER: &str = r#"{"user":{"avatar":"22cb30c85ff45ac4c72de8981500006b28114aa1","billing":"value","createdAt":"1630748523395","defaultTeamId":"example_id","email":"me@example.com","id":"AEIIDYVk59zbFF2Sxfyxxmua","name":"John Doe","username":"jdoe","hasTrialAvailable":"false","stagingPrefix":"string","softBlock":null}}"#;

/// https://vercel.com/docs/rest-api/authentication/get-auth-token-metadata
/// (schema; the page shows no example)
const TOKEN_META: &str = r#"{"token":{"id":"tok_1","name":"senvakara","type":"oauth2-token","kind":"access-token","prefix":"vcp_","suffix":"abcd","origin":"manual","activeAt":1733000000000,"createdAt":1732000000000,"expiresAt":1765000000000,"scopes":[{"type":"team","teamId":"team_1","createdAt":1732000000000}]}}"#;

/// https://vercel.com/docs/rest-api/projects/retrieve-a-list-of-projects
/// (example, a bare array, trimmed)
const PROJECTS: &str = r#"[{"accountId":"example_id","id":"icfg_1234567890","name":"Example Name","framework":"actix-web","createdAt":"123","updatedAt":"123","live":"false","paused":"false","nodeVersion":"10.x","link":{"type":"github","org":"string","repo":"string","repoId":"123","productionBranch":"main"},"latestDeployments":[{"id":"icfg_1234567890","url":"https://example.com","readyState":"BLOCKED","target":"string"}]}]"#;

/// https://vercel.com/docs/rest-api/deployments/list-deployments (example,
/// trimmed)
const DEPLOYMENTS: &str = r#"{"deployments":[{"uid":"dpl_2euZBFqxYdDMDG1jTrHFnNZ2eUVa","id":"dpl_2euZBFqxYdDMDG1jTrHFnNZ2eUVa","name":"docs","url":"docs-9jaeg38me.vercel.app","created":"1609492210000","createdAt":"123","buildingAt":"1609492210000","ready":"1609492210000","state":"READY","readyState":"READY","readySubstate":"PROMOTED","target":"production","source":"cli","type":"LAMBDAS","projectId":"example_id","ownerId":"team_LLHUOMOoDlqOp8wPE4kFo9pE","inspectorUrl":"https://vercel.com/acme/nextjs/J1hXN00qjUeoYfpEEf7dnDtpSiVq","errorCode":"BUILD_FAILED","errorMessage":"The Deployment has been canceled because this project was not affected","creator":{"uid":"eLrCnEgbKhsHyfbiNR7E8496","username":"johndoe","email":"example@example.com"},"meta":"value"}],"pagination":{"count":"20","next":"1540095775951","prev":"1540095775951"}}"#;

/// https://vercel.com/docs/rest-api/deployments/get-deployment-events
/// (example, trimmed, plus a flat event from the schema)
const EVENTS: &str = r#"[{"created":"123","type":"command","payload":{"created":"123","date":"123","deploymentId":"example_id","id":"icfg_1234567890","serial":"string","statusCode":"123","text":"npm run build","requestId":"example_id","info":{"name":"Example Name","type":"string"}}},{"created":200,"date":200,"deploymentId":"d","id":"e","info":{"name":"n","type":"t"},"serial":"s","type":"stderr","text":"warn: something","level":"warning"},{"created":300,"type":"deployment-state","payload":{"date":300,"deploymentId":"d","id":"f","serial":"s"}}]"#;

/// https://vercel.com/docs/rest-api/logs/get-logs-for-a-deployment (schema
/// of one streamed object; the page shows no example)
const RUNTIME: &str = "{\"domain\":\"app.example.com\",\"level\":\"error\",\"message\":\"boom\",\"messageTruncated\":false,\"requestMethod\":\"GET\",\"requestPath\":\"/api/x\",\"responseStatusCode\":500,\"rowId\":\"r1\",\"source\":\"serverless\",\"timestampInMs\":1733000000000}\n{\"level\":\"info\",\"message\":\"ok\",\"messageTruncated\":true,\"timestampInMs\":1733000000001}\n";

/// https://vercel.com/docs/rest-api/projects/retrieve-project-domains-by-project-by-id-or-name
/// (example)
const DOMAINS: &str = r#"{"domains":[{"apexName":"Example Name","createdAt":"123","customEnvironmentId":"example_id","gitBranch":"string","name":"www.example.com","projectId":"example_id","redirect":"example.com","redirectStatusCode":"301","updatedAt":"123","verification":[{"domain":"string","reason":"Customer requested refund","type":"string","value":"string"}],"verified":"false"}],"pagination":{"count":"123","next":"123","prev":"123"}}"#;

fn token() -> Token {
    Token::new(SECRET.into()).unwrap()
}

fn ok(body: &str) -> Response {
    Response {
        status: 200,
        headers: Vec::new(),
        body: body.as_bytes().to_vec(),
        cut: false,
    }
}

fn client(server: &FakeServer) -> Vercel {
    Vercel::with(Https::for_fake_server(
        server.base.clone(),
        Duration::from_millis(800),
    ))
}

#[test]
fn the_documented_examples_parse_into_our_types() {
    assert_eq!(wire::parse_user(&ok(USER)).unwrap(), ("jdoe".into(), false));
    assert_eq!(
        wire::parse_token_expiry(&ok(TOKEN_META)).unwrap(),
        Some(1_765_000_000_000)
    );
    let (projects, more) = wire::parse_projects(&ok(PROJECTS), 100).unwrap();
    assert!(!more);
    assert_eq!(projects[0].name, "Example Name");
    assert_eq!(projects[0].production_branch.as_deref(), Some("main"));
    assert_eq!(projects[0].updated_ms, Some(123));

    let (deployments, next) = wire::parse_deployments(&ok(DEPLOYMENTS)).unwrap();
    assert_eq!(next, Some(1_540_095_775_951));
    let first = &deployments[0];
    assert_eq!(first.state, DeployState::Ready);
    assert_eq!(
        first.url.as_deref(),
        Some("https://docs-9jaeg38me.vercel.app")
    );
    assert_eq!(first.created_ms, Some(1_609_492_210_000));
    assert_eq!(first.environment.as_deref(), Some("production"));

    let (domains, next) = wire::parse_domains(&ok(DOMAINS)).unwrap();
    assert_eq!(next, Some(123));
    assert_eq!(
        domains[0],
        Domain {
            name: "www.example.com".into(),
            verified: false,
            redirect: Some("example.com".into())
        }
    );
}

#[test]
fn build_events_become_log_lines_and_state_changes_are_left_out() {
    let lines = wire::parse_events(&ok(EVENTS)).unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].message, "npm run build");
    assert_eq!(lines[0].source.as_deref(), Some("command"));
    assert_eq!(lines[0].status, Some(123));
    assert_eq!(lines[1].level, Level::Warning);
    assert_eq!(lines[1].time_ms, Some(200));
}

#[test]
fn runtime_log_lines_keep_level_path_and_status() {
    let lines: Vec<LogLine> = RUNTIME
        .as_bytes()
        .split(|&b| b == b'\n')
        .filter_map(wire::parse_runtime_line)
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].level, Level::Error);
    assert_eq!(lines[0].path.as_deref(), Some("/api/x"));
    assert_eq!(lines[0].status, Some(500));
    assert!(lines[1].message.ends_with('…'));
}

#[test]
fn unknown_states_and_a_wrapped_project_list_are_tolerated() {
    assert_eq!(
        wire::deploy_state("BLOCKED"),
        DeployState::Other("BLOCKED".into())
    );
    let wrapped = r#"{"projects":[{"id":"p","name":"n","unknown":1}],"pagination":{"count":1,"next":"JBSWY3DPEHPK3PXP"}}"#;
    let (projects, more) = wire::parse_projects(&ok(wrapped), 100).unwrap();
    assert_eq!((projects.len(), more), (1, true));
    assert!(wire::parse_projects(&ok("{\"nope\":1}"), 100).is_err());
}

#[test]
fn errors_carry_vercels_message() {
    let forbidden = Response {
        status: 403,
        ..ok(r#"{"error":{"code":"forbidden","message":"Not authorized"}}"#)
    };
    assert_eq!(
        wire::describe(&forbidden),
        Error::MissingPermission("Not authorized".into())
    );
}

#[test]
fn rate_limit_headers_are_read_with_the_reset_as_seconds_from_now() {
    let response = Response {
        headers: vec![
            ("x-ratelimit-limit".into(), "60".into()),
            ("x-ratelimit-remaining".into(), "59".into()),
            ("x-ratelimit-reset".into(), "1735689660".into()),
        ],
        ..ok("")
    };
    assert_eq!(
        wire::rate_limit(&response, 1_735_689_600),
        Some(RateLimit {
            limit: Some(60),
            remaining: Some(59),
            reset_in_secs: Some(60)
        })
    );
    assert_eq!(wire::rate_limit(&ok(""), 0), None);
}

#[test]
fn a_token_check_names_the_owner_expiry_and_a_refused_project_list() {
    let server = FakeServer::start(vec![
        reply(200, &[], USER),
        reply(200, &[], TOKEN_META),
        reply(
            403,
            &[],
            r#"{"error":{"code":"forbidden","message":"Not authorized"}}"#,
        ),
    ]);
    let check = client(&server)
        .check_token(&token(), Some("team_1"))
        .unwrap();
    assert_eq!(check.owner, "jdoe");
    assert_eq!(check.expires_at_ms, Some(1_765_000_000_000));
    assert_eq!(check.missing.len(), 1);
    let seen = server.seen();
    assert!(seen[0].starts_with("GET /v2/user?teamId=team_1 "));
    assert!(seen[1].starts_with("GET /v5/user/tokens/current "));
    assert!(seen[2].starts_with("GET /v10/projects?limit=1&teamId=team_1 "));
}

#[test]
fn a_revoked_token_ends_in_connect_again() {
    let server = FakeServer::start(vec![
        reply(401, &[], r#"{"error":{"message":"x"}}"#),
        reply(
            403,
            &[],
            r#"{"error":{"code":"forbidden","message":"Not authorized"}}"#,
        ),
    ]);
    let vercel = client(&server);
    assert_eq!(vercel.projects(&token(), None), Err(Error::ConnectAgain));
    assert_eq!(vercel.check_token(&token(), None), Err(Error::ConnectAgain));
}

#[test]
fn deployments_follow_pagination_next_as_until() {
    let page =
        |next: &str| DEPLOYMENTS.replace(r#""next":"1540095775951""#, &format!(r#""next":{next}"#));
    let server = FakeServer::start(vec![
        reply(200, &[], &page("1540095775951")),
        reply(200, &[], &page("null")),
    ]);
    let list = client(&server)
        .deployments(&token(), None, "prj_1", 30)
        .unwrap();
    assert_eq!((list.items.len(), list.more), (2, false));
    let seen = server.seen();
    assert!(seen[0].starts_with("GET /v7/deployments?projectId=prj_1&limit=20 "));
    assert!(
        seen[1].starts_with("GET /v7/deployments?projectId=prj_1&limit=20&until=1540095775951 ")
    );
}

#[test]
fn deployment_paging_stops_at_a_cursor_that_does_not_go_back_in_time() {
    let page =
        |next: &str| DEPLOYMENTS.replace(r#""next":"1540095775951""#, &format!(r#""next":{next}"#));
    let server = FakeServer::start(
        (0..8)
            .map(|i| reply(200, &[], &page(["2", "1"][i % 2])))
            .collect(),
    );
    let _ = client(&server).deployments(&token(), None, "prj_1", 100);
    assert_eq!(
        server.seen().len(),
        3,
        "the third page repeats an older cursor"
    );
}

#[test]
fn the_build_log_is_asked_newest_first_and_returned_oldest_first() {
    let server = FakeServer::start(vec![reply(200, &[], EVENTS)]);
    let lines = client(&server)
        .build_log(&token(), Some("team_1"), "dpl_1", 50)
        .unwrap();
    assert_eq!(lines[0].message, "warn: something");
    assert!(server.seen()[0].starts_with(
        "GET /v3/deployments/dpl_1/events?direction=backward&limit=50&follow=0&teamId=team_1 "
    ));
}

#[test]
fn runtime_logs_are_read_from_the_stream() {
    let server = FakeServer::start(vec![reply(200, &[], RUNTIME)]);
    let logs = client(&server)
        .runtime_logs(&token(), None, "prj_1", "dpl_1")
        .unwrap();
    assert_eq!((logs.items.len(), logs.more), (2, false));
    assert!(server.seen()[0].starts_with("GET /v1/projects/prj_1/deployments/dpl_1/runtime-logs "));
}

#[test]
fn malformed_ids_are_refused_before_anything_is_sent() {
    let server = FakeServer::start(vec![]);
    let vercel = client(&server);
    for bad in ["", "../x", "a/b", "a?b=c", "a b"] {
        assert!(matches!(
            vercel.deployments(&token(), None, bad, 10),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            vercel.domains(&token(), Some(bad), "prj"),
            Err(Error::Invalid(_))
        ));
    }
    assert!(server.seen().is_empty());
}
