//! Fixtures are written from the examples on Cloudflare's API and
//! analytics pages (read 2026-12-11), not from a live account; each names
//! its page. The error bodies come from one probe with a made-up token.

use super::*;
use crate::https::fake::{reply, FakeServer};
use crate::model::Level;

const SECRET: &str = "cf_fake-token-1";
const ACCOUNT: &str = "023e105f4ecef8ad9ca31a8372d0c353";

/// https://developers.cloudflare.com/api/resources/user/subresources/tokens/methods/verify/
const VERIFY: &str = r#"{"errors":[],"messages":[],"success":true,"result":{"expires_on":"2020-01-01T00:00:00Z","id":"ed17574386854bf78a67040be0a770b0","not_before":"2018-07-01T05:20:00Z","status":"active"}}"#;

/// https://developers.cloudflare.com/api/resources/accounts/methods/list/
const ACCOUNTS: &str = r#"{"errors":[],"messages":[],"success":true,"result_info":{"count":1,"page":1,"per_page":20,"total_count":2000},"result":[{"created_on":"2014-03-01T12:21:02Z","id":"023e105f4ecef8ad9ca31a8372d0c353","legacy_flags":{"enterprise_zone_quota":{"available":168,"current":82,"maximum":250}},"name":"Demo Account","settings":{"abuse_contact_email":"string","enforce_twofactor":false},"type":"standard"}]}"#;

/// https://developers.cloudflare.com/api/resources/zones/methods/list/
/// (trimmed)
const ZONES: &str = r##"{"errors":[],"messages":[],"success":true,"result_info":{"count":1,"page":1,"per_page":20,"total_count":2000,"total_pages":100},"result":[{"account":{"id":"023e105f4ecef8ad9ca31a8372d0c353","name":"Example Account Name"},"id":"023e105f4ecef8ad9ca31a8372d0c353","name":"example.com","paused":false,"permissions":["#worker:read"],"plan":{"can_subscribe":false,"currency":"USD","id":"023e105f4ecef8ad9ca31a8372d0c353","legacy_id":"free","name":"Example Org","price":10.99},"status":"active","type":"full"}]}"##;

/// https://developers.cloudflare.com/api/resources/workers/subresources/beta/subresources/workers/methods/list/
/// (the start of the example item; the envelope as on the other pages)
const WORKERS: &str = r#"{"errors":[],"messages":[],"success":true,"result_info":{"count":1,"page":1,"per_page":100,"total_count":1,"total_pages":1},"result":[{"created_on":"2019-08-24T14:15:22Z","deployed_on":"2019-08-24T14:15:22Z","id":"e8f70fdbc8b1fb0b8ddb1af166186758","logpush":false,"name":"my-worker"}]}"#;

/// https://developers.cloudflare.com/api/resources/workers/subresources/scripts/subresources/deployments/methods/list/
const WORKER_DEPLOYMENTS: &str = r#"{"errors":[],"messages":[],"success":true,"result_info":{"count":1,"page":1,"per_page":20,"total_count":2000,"total_pages":1},"result":{"deployments":[{"annotations":{"workers/message":"Deploy bug fix.","workers/triggered_by":"deployment"},"author_email":"user@example.com","created_on":"2019-08-24T14:15:22Z","id":"497f6eca-6276-4993-bfeb-53cbbbba6f08","source":"api","strategy":"percentage","versions":[{"percentage":100,"version_id":"023e105f-2a42-4f8b-a1c1-73f6a2a30c0f"}]},{"created_on":"2019-08-20T10:00:00Z","id":"older"}]}}"#;

/// https://developers.cloudflare.com/api/resources/pages/subresources/projects/subresources/deployments/methods/list/
/// (trimmed)
const PAGES_DEPLOYMENTS: &str = r#"{"errors":[],"messages":[],"success":true,"result_info":{"count":1,"page":1,"per_page":20,"total_count":2000,"total_pages":100},"result":[{"aliases":["https://branchname.projectname.pages.dev"],"created_on":"2021-03-09T00:55:03.923456Z","deployment_trigger":{"metadata":{"branch":"main","commit_dirty":false,"commit_hash":"ad9ccd918a81025731e10e40267e11273a263421","commit_message":"Update index.html"},"type":"ad_hoc"},"environment":"preview","id":"f64788e9-fccd-4d4a-a28a-cb84f88f6","is_skipped":true,"latest_stage":{"ended_on":"2021-03-09T00:58:59.045655","name":"deploy","started_on":"2021-03-09T00:55:03.923456Z","status":"success"},"modified_on":"2021-03-09T00:58:59.045655","project_id":"7b162ea7-7367-4d67-bcde-1160995d5","project_name":"this-is-my-project-01","short_id":"f64788e9","skip_reason":"commit_message","url":"https://f64788e9.ninjakittens.pages.dev","uses_functions":true}]}"#;

/// https://developers.cloudflare.com/analytics/graphql-api/tutorials/querying-workers-metrics/
const WORKER_METRICS: &str = r#"{"data":{"viewer":{"accounts":[{"workersInvocationsAdaptive":[{"dimensions":{"datetime":"2020-05-04T18:10:35Z","scriptName":"worker-subrequest-test-client","status":"success"},"quantiles":{"cpuTimeP50":206,"cpuTimeP99":261.19},"sum":{"errors":0,"requests":1,"subrequests":0}}]}]}},"errors":null}"#;

/// https://developers.cloudflare.com/analytics/graphql-api/tutorials/end-customer-analytics/
const TRAFFIC: &str = r#"{"data":{"viewer":{"zones":[{"httpRequestsAdaptiveGroups":[{"dimensions":{"datetimeHour":"2022-07-21T10:00:00Z"},"sum":{"edgeResponseBytes":19849385,"visits":4383}}]}]}},"errors":null}"#;

/// https://developers.cloudflare.com/analytics/graphql-api/tutorials/querying-firewall-events/
const FIREWALL: &str = r#"{"data":{"viewer":{"zones":[{"firewallEventsAdaptive":[{"action":"log","clientAsn":"5089","clientCountryName":"GB","clientIP":"203.0.113.69","clientRequestPath":"/%3Cscript%3Ealert()%3C/script%3E","clientRequestQuery":"","datetime":"2020-04-24T10:11:24Z","source":"waf","userAgent":"Mozilla/5.0 ..."}]}]}},"errors":null}"#;

/// https://developers.cloudflare.com/api/resources/workers/subresources/observability/subresources/telemetry/methods/query/
/// (the schema example, trimmed, with values filled in)
const LOGS: &str = r#"{"errors":[],"messages":[],"success":true,"result":{"events":{"count":1,"events":[{"$metadata":{"id":"ev1","level":"error","message":"Uncaught TypeError","service":"my-worker","statusCode":500,"url":"https://my-worker.example.workers.dev/x"},"$workers":{"eventType":"fetch","outcome":"exception","scriptName":"my-worker"},"dataset":"cloudflare-workers","source":"x","timestamp":1733000000000}],"fields":[],"series":[]}}}"#;

/// Answers to a made-up token in a probe on 2026-12-11 (not documented).
const BAD_TOKEN_403: &str = r#"{"success":false,"errors":[{"code":9109,"message":"Invalid access token"}],"messages":[],"result":null}"#;
const NO_PERMISSION_403: &str = r#"{"success":false,"errors":[{"code":10000,"message":"Authentication error"}],"messages":[],"result":null}"#;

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

fn client(server: &FakeServer) -> Cloudflare {
    Cloudflare::with(Https::for_fake_server(
        server.base.clone(),
        Duration::from_millis(800),
    ))
}

fn day() -> Window {
    Window::new(1_733_000_000_000, 1_733_086_400_000).unwrap()
}

#[test]
fn the_documented_rest_examples_parse_into_our_types() {
    let (status, expires) = wire::parse_verify(&ok(VERIFY)).unwrap();
    assert_eq!(
        (status.as_str(), expires),
        ("active", Some(1_577_836_800_000))
    );
    let (accounts, _) = wire::parse_accounts(&ok(ACCOUNTS)).unwrap();
    assert_eq!(accounts[0].name, "Demo Account");
    let (zones, info) = wire::parse_zones(&ok(ZONES)).unwrap();
    assert_eq!(zones[0].plan.as_deref(), Some("free"));
    assert_eq!(info.and_then(|info| info.total_pages), Some(100));
    let (workers, _) = wire::parse_workers(&ok(WORKERS)).unwrap();
    assert_eq!(workers[0].name, "my-worker");
    let (deployments, _) = wire::parse_worker_deployments(&ok(WORKER_DEPLOYMENTS)).unwrap();
    assert_eq!(deployments[0].message.as_deref(), Some("Deploy bug fix."));
    let (pages, _) = wire::parse_pages_deployments(&ok(PAGES_DEPLOYMENTS)).unwrap();
    let pages = &pages[0];
    assert_eq!(pages.state, DeployState::Ready);
    assert_eq!(pages.branch.as_deref(), Some("main"));
    assert_eq!(pages.message.as_deref(), Some("Update index.html"));
    assert_eq!(
        pages.url.as_deref(),
        Some("https://f64788e9.ninjakittens.pages.dev")
    );
}

#[test]
fn the_documented_analytics_and_log_examples_parse_into_our_types() {
    let points = analytics::parse_workers(&ok(WORKER_METRICS)).unwrap();
    assert_eq!(points[0].requests, 1);
    assert_eq!(points[0].cpu_time_p99, Some(261.19));
    assert_eq!(points[0].status, "success");
    let traffic = analytics::parse_traffic(&ok(TRAFFIC)).unwrap();
    assert_eq!(traffic[0].visits, Some(4383));
    assert_eq!(traffic[0].requests, None);
    let events = analytics::parse_firewall(&ok(FIREWALL)).unwrap();
    assert_eq!(
        (events[0].action.as_str(), events[0].source.as_str()),
        ("log", "waf")
    );
    let lines = logs::parse(&ok(LOGS)).unwrap();
    assert_eq!(lines[0].level, Level::Error);
    assert_eq!(lines[0].status, Some(500));
    assert_eq!(lines[0].source.as_deref(), Some("my-worker"));
}

#[test]
fn a_dead_token_and_a_missing_permission_are_told_apart() {
    let with = |status, body: &str| Response { status, ..ok(body) };
    assert_eq!(
        wire::describe(&with(403, BAD_TOKEN_403)),
        Error::ConnectAgain
    );
    assert_eq!(
        wire::describe(&with(403, NO_PERMISSION_403)),
        Error::MissingPermission("Authentication error".into())
    );
    assert_eq!(
        wire::describe(&with(401, NO_PERMISSION_403)),
        Error::ConnectAgain
    );
}

#[test]
fn a_dataset_the_plan_lacks_is_a_plan_limit() {
    let body =
        r#"{"data":null,"errors":[{"message":"zone 'x' does not have access to the path"}]}"#;
    assert!(matches!(
        analytics::parse_firewall(&ok(body)),
        Err(Error::PlanLimit(_))
    ));
    assert!(matches!(
        analytics::parse_traffic(&ok(r#"{"data":null,"errors":null}"#)),
        Err(Error::Unexpected { .. })
    ));
}

#[test]
fn rate_limit_headers_are_read_from_ratelimit_and_its_policy() {
    let response = Response {
        headers: vec![
            ("ratelimit".into(), "\"default\";r=50;t=30".into()),
            ("ratelimit-policy".into(), "\"burst\";q=100;w=60".into()),
        ],
        ..ok("")
    };
    assert_eq!(
        wire::rate_limit(&response, 0),
        Some(RateLimit {
            limit: Some(100),
            remaining: Some(50),
            reset_in_secs: Some(30)
        })
    );
}

#[test]
fn pages_stages_map_to_deploy_states() {
    assert_eq!(wire::pages_state("build", "active"), DeployState::Building);
    assert_eq!(wire::pages_state("queued", "idle"), DeployState::Queued);
    assert_eq!(wire::pages_state("build", "failure"), DeployState::Failed);
    assert_eq!(wire::pages_state("deploy", "skipped"), DeployState::Skipped);
}

#[test]
fn lists_follow_result_info_total_pages() {
    let last = ZONES.replace(r#""total_pages":100"#, r#""total_pages":2"#);
    let server = FakeServer::start(vec![reply(200, &[], &last), reply(200, &[], &last)]);
    let zones = client(&server).zones(&token(), Some(ACCOUNT)).unwrap();
    assert_eq!((zones.items.len(), zones.more), (2, false));
    let seen = server.seen();
    assert!(seen[0].starts_with(&format!(
        "GET /client/v4/zones?account.id={ACCOUNT}&page=1&per_page=50 "
    )));
    assert!(seen[1].contains("&page=2&per_page=50 "));
}

#[test]
fn the_first_worker_deployment_is_the_one_serving_traffic() {
    let server = FakeServer::start(vec![reply(200, &[], WORKER_DEPLOYMENTS)]);
    let list = client(&server)
        .worker_deployments(&token(), ACCOUNT, "my-worker")
        .unwrap();
    assert_eq!(list.items[0].state, DeployState::Ready);
    assert_eq!(list.items[1].state, DeployState::Other("previous".into()));
}

#[test]
fn a_token_check_names_the_accounts_and_the_refused_permissions() {
    let forbidden = || reply(403, &[], NO_PERMISSION_403);
    let empty_zones = r#"{"success":true,"errors":[],"result":[],"result_info":{"total_pages":0}}"#;
    let server = FakeServer::start(vec![
        reply(200, &[], VERIFY),
        reply(200, &[], ACCOUNTS),
        forbidden(),
        reply(200, &[], r#"{"success":true,"errors":[],"result":[]}"#),
        reply(200, &[], WORKER_METRICS),
        forbidden(),
        reply(200, &[], empty_zones),
    ]);
    let check = client(&server).check_token(&token(), None).unwrap();
    assert_eq!(check.owner, "Demo Account");
    assert_eq!(
        check.missing,
        ["Workers Scripts Read", "Workers Observability Read"]
    );
    let seen = server.seen();
    assert_eq!(seen.len(), 7);
    assert!(seen[4].starts_with("POST /client/v4/graphql "));
    assert!(seen[4].contains("workersInvocationsAdaptive"));
    assert!(seen[5].starts_with(&format!(
        "POST /client/v4/accounts/{ACCOUNT}/workers/observability/telemetry/query "
    )));
    assert!(seen
        .iter()
        .all(|request| request.matches(SECRET).count() == 1));
}

#[test]
fn an_account_id_from_the_answer_is_checked_before_it_reaches_a_path() {
    let accounts = ACCOUNTS.replace(ACCOUNT, "a%2F..%2Fuser");
    let server = FakeServer::start(vec![
        reply(200, &[], VERIFY),
        reply(200, &[], &accounts),
        reply(200, &[], r#"{"success":true,"errors":[],"result":[]}"#),
    ]);
    assert!(client(&server).check_token(&token(), None).is_err());
    assert!(server.seen().iter().all(|request| !request.contains('%')));
}

#[test]
fn an_inactive_or_unknown_token_ends_in_connect_again() {
    let expired = VERIFY.replace(r#""status":"active""#, r#""status":"expired""#);
    let server = FakeServer::start(vec![
        reply(200, &[], &expired),
        reply(
            401,
            &[],
            r#"{"success":false,"errors":[{"code":1000,"message":"Invalid API Token"}]}"#,
        ),
    ]);
    let cloudflare = client(&server);
    assert_eq!(
        cloudflare.check_token(&token(), None),
        Err(Error::ConnectAgain)
    );
    assert_eq!(
        cloudflare.check_token(&token(), None),
        Err(Error::ConnectAgain)
    );
}

#[test]
fn analytics_ask_for_the_window_in_variables_and_refuse_a_long_one() {
    let server = FakeServer::start(vec![reply(200, &[], FIREWALL)]);
    let cloudflare = client(&server);
    let events = cloudflare
        .firewall_events(&token(), ACCOUNT, day())
        .unwrap();
    assert_eq!(events.len(), 1);
    let body = &server.seen()[0];
    assert!(
        body.contains(r#""datetime_geq":"2024-11-30T20:53:20Z""#),
        "{body}"
    );
    assert!(body.contains(&format!(r#""zoneTag":"{ACCOUNT}""#)));
    let long = Window::new(0, 40 * DAY_MS).unwrap();
    assert!(matches!(
        cloudflare.zone_traffic(&token(), ACCOUNT, long),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        cloudflare.worker_logs(&token(), ACCOUNT, "w", long, 10),
        Err(Error::Invalid(_))
    ));
    assert_eq!(server.seen().len(), 1);
}

#[test]
fn malformed_ids_are_refused_before_anything_is_sent() {
    let server = FakeServer::start(vec![]);
    let cloudflare = client(&server);
    for bad in ["", "a/b", "../x", "a?b"] {
        assert!(matches!(
            cloudflare.workers(&token(), bad),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            cloudflare.worker_deployments(&token(), ACCOUNT, bad),
            Err(Error::Invalid(_))
        ));
    }
    assert!(server.seen().is_empty());
}
