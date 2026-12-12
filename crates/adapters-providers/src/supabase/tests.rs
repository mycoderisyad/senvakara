//! Fixtures are written from the schemas of Supabase's OpenAPI file
//! (https://api.supabase.com/api/v1-json, read 2026-12-11), not from a
//! live account; the reference pages show no example answers. Each names
//! its endpoint page.

use super::*;
use crate::https::fake::{reply, FakeServer};
use crate::model::Level;

const SECRET: &str = "sbp_fake-token-1";

/// https://supabase.com/docs/reference/api/v1-get-profile (schema)
const PROFILE: &str =
    r#"{"gotrue_id":"6b0e0f0a","primary_email":"me@example.com","username":"jdoe","extra":1}"#;

/// https://supabase.com/docs/reference/api/v1-list-all-organizations (schema)
const ORGANIZATIONS: &str = r#"[{"id":"org_1","slug":"acme","name":"Acme"}]"#;

/// https://supabase.com/docs/reference/api/v1-list-all-projects (schema)
const PROJECTS: &str = r#"[{"id":"abcdefghijklmnopqrst","ref":"abcdefghijklmnopqrst","organization_id":"org_1","organization_slug":"acme","name":"shop","region":"ap-southeast-1","created_at":"2026-01-02T03:04:05.000Z","status":"ACTIVE_HEALTHY","database":{"host":"db.x.supabase.co","version":"15.1"}},{"ref":"zyxwvutsrqponmlkjihg","name":"old","status":"INACTIVE"}]"#;

/// https://supabase.com/docs/reference/api/v1-get-services-health (schema)
const HEALTH: &str = r#"[{"name":"auth","healthy":true,"status":"ACTIVE_HEALTHY","info":{"name":"GoTrue","version":"2.1","description":"x"}},{"name":"db","healthy":false,"status":"UNHEALTHY","error":"connection refused"},{"name":"realtime","healthy":false,"status":"COMING_UP"}]"#;

/// https://supabase.com/docs/reference/api/v1-get-project-logs (schema:
/// `{result, error}`; the rows are the columns our query selects)
const LOGS: &str = r#"{"result":[{"id":"b","timestamp":1733000000002000,"event_message":"GET /rest/v1/items","severity_text":"ERROR","path":"/rest/v1/items","status":500},{"id":"a","timestamp":"2024-11-30T00:00:00Z","event_message":"GET /","severity_text":null,"path":"","status":0}],"error":null}"#;

/// https://supabase.com/docs/reference/api/v1-get-project-usage-api-count
/// (schema)
const COUNTS: &str = r#"{"result":[{"timestamp":"2026-01-01T01:00:00Z","total_auth_requests":3,"total_realtime_requests":0,"total_rest_requests":"42","total_storage_requests":1},{"timestamp":"2026-01-01T00:00:00Z","total_rest_requests":7}]}"#;

/// https://supabase.com/docs/reference/api/v1-get-project-usage-request-count
/// (schema)
const TOTAL: &str = r#"{"result":[{"count":1234}]}"#;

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

fn client(server: &FakeServer) -> Supabase {
    Supabase::with(Https::for_fake_server(
        server.base.clone(),
        Duration::from_millis(800),
    ))
}

fn hour() -> Window {
    Window::new(1_733_000_000_000, 1_733_003_600_000).unwrap()
}

#[test]
fn the_documented_shapes_parse_into_our_types() {
    assert_eq!(wire::parse_profile(&ok(PROFILE)).unwrap(), "jdoe");
    assert_eq!(
        wire::parse_organizations(&ok(ORGANIZATIONS)).unwrap(),
        ["Acme"]
    );
    let projects = wire::parse_projects(&ok(PROJECTS)).unwrap();
    assert_eq!(projects[0].reference, "abcdefghijklmnopqrst");
    assert_eq!(projects[0].status, ProjectStatus::Healthy);
    assert_eq!(projects[0].organization.as_deref(), Some("acme"));
    assert!(projects[0].created_ms.is_some());
    assert_eq!(projects[1].status, ProjectStatus::Paused);

    let health = wire::parse_health(&ok(HEALTH)).unwrap();
    assert_eq!(health[0].health, Health::Healthy);
    assert_eq!(health[1].health, Health::Unhealthy);
    assert_eq!(health[1].error.as_deref(), Some("connection refused"));
    assert_eq!(health[2].health, Health::ComingUp);

    let counts = wire::parse_counts(&ok(COUNTS)).unwrap();
    assert_eq!(counts.len(), 2);
    assert_eq!(counts[0].rest, 7);
    assert_eq!((counts[1].auth, counts[1].rest), (3, 42));
    assert_eq!(wire::parse_total(&ok(TOTAL)).unwrap(), 1234);
}

#[test]
fn log_rows_become_lines_oldest_first_with_any_timestamp_form() {
    let lines = wire::parse_logs(&ok(LOGS), "edge_logs").unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].message, "GET /");
    assert_eq!(lines[0].level, Level::Info);
    assert_eq!(lines[0].path, None);
    assert_eq!(lines[0].status, None);
    assert_eq!(lines[1].time_ms, Some(1_733_000_000_002));
    assert_eq!(lines[1].level, Level::Error);
    assert_eq!(lines[1].status, Some(500));
    assert_eq!(lines[1].source.as_deref(), Some("edge_logs"));
}

#[test]
fn an_error_inside_a_successful_answer_is_a_rejected_query() {
    let body = r#"{"result":[],"error":{"code":400,"message":"bad sql"}}"#;
    assert_eq!(
        wire::parse_logs(&ok(body), "x"),
        Err(Error::Rejected("bad sql".into()))
    );
    assert_eq!(
        wire::parse_total(&ok(r#"{"error":"over quota"}"#)),
        Err(Error::Rejected("over quota".into()))
    );
}

#[test]
fn errors_carry_supabases_message_and_a_plan_gate_is_a_plan_limit() {
    let refused = Response {
        status: 403,
        ..ok(r#"{"message":"Forbidden resource"}"#)
    };
    assert_eq!(
        wire::describe(&refused),
        Error::MissingPermission("Forbidden resource".into())
    );
    let gated = Response {
        status: 403,
        ..ok(r#"{"message":"Upgrade","error":{"code":"entitlement_required"}}"#)
    };
    assert_eq!(wire::describe(&gated), Error::PlanLimit("Upgrade".into()));
}

#[test]
fn rate_limit_headers_are_read_with_the_reset_already_in_seconds() {
    let response = Response {
        headers: vec![
            ("x-ratelimit-limit".into(), "120".into()),
            ("x-ratelimit-remaining".into(), "119".into()),
            ("x-ratelimit-reset".into(), "42".into()),
        ],
        ..ok("")
    };
    assert_eq!(
        wire::rate_limit(&response, 1_735_689_600),
        Some(RateLimit {
            limit: Some(120),
            remaining: Some(119),
            reset_in_secs: Some(42)
        })
    );
}

#[test]
fn a_token_check_names_the_owner_and_each_refused_permission() {
    let refused = r#"{"message":"Forbidden resource"}"#;
    let server = FakeServer::start(vec![
        reply(403, &[], refused),
        reply(200, &[], ORGANIZATIONS),
        reply(200, &[], PROJECTS),
        reply(403, &[], refused),
        reply(200, &[], LOGS),
    ]);
    let check = client(&server).check_token(&token(), None).unwrap();
    assert_eq!(check.owner, "Acme");
    assert_eq!(check.expires_at_ms, None);
    assert_eq!(check.missing, ["Usage analytics (read)"]);
    let seen = server.seen();
    assert!(seen[0].starts_with("GET /v1/profile "));
    assert!(seen[1].starts_with("GET /v1/organizations "));
    assert!(seen[2].starts_with("GET /v1/projects "));
    assert!(seen[3].starts_with(
        "GET /v1/projects/abcdefghijklmnopqrst/analytics/endpoints/usage.api-requests-count "
    ));
    assert!(
        seen[4].starts_with("GET /v1/projects/abcdefghijklmnopqrst/analytics/endpoints/logs?sql=")
    );
}

#[test]
fn a_project_ref_from_the_answer_is_checked_before_it_reaches_a_path() {
    let projects = PROJECTS.replacen("\"ref\":\"abcdefghijklmnopqrst\"", "\"ref\":\"a%2F..\"", 1);
    let server = FakeServer::start(vec![
        reply(200, &[], PROFILE),
        reply(200, &[], &projects),
        reply(200, &[], TOTAL),
    ]);
    assert!(client(&server).check_token(&token(), None).is_err());
    assert!(server.seen().iter().all(|request| !request.contains('%')));
}

#[test]
fn a_revoked_token_ends_in_connect_again() {
    let server = FakeServer::start(vec![
        reply(401, &[], r#"{"message":"Unauthorized"}"#),
        reply(401, &[], r#"{"message":"Unauthorized"}"#),
    ]);
    let supabase = client(&server);
    assert_eq!(
        supabase.check_token(&token(), None),
        Err(Error::ConnectAgain)
    );
    assert_eq!(supabase.projects(&token()), Err(Error::ConnectAgain));
}

#[test]
fn a_logs_query_is_built_here_and_sent_encoded_with_its_window() {
    let server = FakeServer::start(vec![reply(200, &[], LOGS)]);
    let logs = client(&server)
        .logs(&token(), "abcdefghijklmnopqrst", LogSource::Edge, hour(), 2)
        .unwrap();
    assert_eq!((logs.items.len(), logs.more), (2, true));
    let seen = &server.seen()[0];
    let sql = encode(&log_sql(LogSource::Edge, 2));
    let start = encode(&format_secs(hour().from_ms()));
    let end = encode(&format_secs(hour().to_ms()));
    assert!(seen.starts_with(&format!(
        "GET /v1/projects/abcdefghijklmnopqrst/analytics/endpoints/logs?sql={sql}&iso_timestamp_start={start}&iso_timestamp_end={end} "
    )));
    assert!(start.starts_with("2024-11-30T20%3A53%3A20"));
    assert!(!sql.contains(' ') && !sql.contains('\''));
    assert!(log_sql(LogSource::Postgres, 5).contains("where source = 'postgres_logs'"));
    assert!(!log_sql(LogSource::Postgres, 5).contains("log_attributes"));
}

#[test]
fn a_window_over_a_day_and_a_malformed_ref_are_refused_before_sending() {
    let server = FakeServer::start(vec![]);
    let supabase = client(&server);
    let two_days = Window::new(0, 2 * 24 * HOUR_MS).unwrap();
    assert!(matches!(
        supabase.logs(&token(), "abc", LogSource::Auth, two_days, 10),
        Err(Error::Invalid(_))
    ));
    for bad in ["", "../x", "a/b", "a?b=c", "a b"] {
        assert!(matches!(
            supabase.health(&token(), bad, &Service::ALL),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            supabase.request_total(&token(), bad),
            Err(Error::Invalid(_))
        ));
    }
    assert!(matches!(
        supabase.health(&token(), "abc", &[]),
        Err(Error::Invalid(_))
    ));
    assert!(server.seen().is_empty());
}

#[test]
fn a_used_up_log_quota_is_a_plan_limit() {
    let server = FakeServer::start(vec![reply(402, &[], r#"{"message":"Payment required"}"#)]);
    assert_eq!(
        client(&server).logs(&token(), "abc", LogSource::Auth, hour(), 10),
        Err(Error::PlanLimit("Payment required".into()))
    );
}

#[test]
fn health_counts_and_metrics_ask_the_documented_paths() {
    let server = FakeServer::start(vec![
        reply(200, &[], HEALTH),
        reply(200, &[], COUNTS),
        reply(200, &[], "# TYPE up gauge\nup{service_type=\"db\"} 1\n"),
    ]);
    let supabase = client(&server);
    assert_eq!(
        supabase
            .health(&token(), "abc", &[Service::Auth, Service::Db])
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        supabase
            .request_counts(&token(), "abc", Interval::Hour1)
            .unwrap()
            .len(),
        2
    );
    let samples = supabase.metrics(&token(), "abc").unwrap();
    assert_eq!(samples[0].labels, [("service_type".into(), "db".into())]);
    let seen = server.seen();
    assert!(seen[0].starts_with("GET /v1/projects/abc/health?services=auth,db&timeout_ms=4000 "));
    assert!(seen[1]
        .starts_with("GET /v1/projects/abc/analytics/endpoints/usage.api-counts?interval=1hr "));
    assert!(seen[2].starts_with("GET /v1/projects/abc/analytics/endpoints/metrics "));
}
