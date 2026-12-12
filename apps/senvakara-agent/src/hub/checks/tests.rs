//! Every check kind against local stand-ins on loopback (MON-IMPL-42 pass
//! line), and the SSRF rule.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener};

use senvakara_monitor_core::protocol::CheckSpec;
use senvakara_monitor_core::uptime::Outcome;
use serde_json::{json, Value};

use super::*;
use crate::hub::testing::{answer, serve_http, serve_tls, test_cert};
use crate::hub::{MsClock, SystemMsClock};

fn spec(target: Value, allow_private: bool) -> CheckSpec {
    serde_json::from_value(json!({
        "id": "c",
        "timeout_secs": 2,
        "allow_private": allow_private,
        "target": target
    }))
    .unwrap()
}

fn now() -> i64 {
    SystemMsClock.now_ms()
}

fn outcome(target: Value) -> Outcome {
    run(&spec(target, true), &Net::public(), now())
        .result
        .outcome
}

fn down_reason(found: Outcome) -> String {
    match found {
        Outcome::Down { reason } => reason,
        other => panic!("expected down, got {other:?}"),
    }
}

fn url(address: SocketAddr, path: &str) -> String {
    format!("http://{address}{path}")
}

#[test]
fn an_http_check_is_up_on_an_accepted_status_and_down_otherwise() {
    let address = serve_http(vec![answer(200, "", "ok"), answer(503, "", "busy")]);
    let target = json!({"type": "http", "url": url(address, "/health")});
    let measured = run(&spec(target.clone(), true), &Net::public(), now());
    assert_eq!(measured.result.outcome, Outcome::Up);
    assert!(measured.result.response_ms.is_some());
    assert_eq!(down_reason(outcome(target)), "status 503");
}

#[test]
fn listed_codes_and_ranges_decide_what_counts_as_up() {
    let address = serve_http(vec![answer(418, "", ""), answer(200, "", "")]);
    let teapot = json!({"type": "http", "url": url(address, "/"), "accepted": ["400-418"]});
    assert_eq!(outcome(teapot), Outcome::Up);
    let only_204 = json!({"type": "http", "url": url(address, "/"), "accepted": ["204"]});
    assert_eq!(down_reason(outcome(only_204)), "status 200");
}

#[test]
fn the_body_must_match_by_text_regex_or_json_path() {
    let body = r#"{"status":"ok","db":{"up":true}}"#;
    let address = serve_http(vec![
        answer(200, "", body),
        answer(200, "", body),
        answer(200, "", body),
        answer(200, "", body),
    ]);
    let check = |matcher: Value| {
        outcome(json!({"type": "http", "url": url(address, "/"), "body": matcher}))
    };
    assert_eq!(
        check(json!({"type": "text", "text": "\"ok\""})),
        Outcome::Up
    );
    assert_eq!(
        check(json!({"type": "regex", "pattern": "db.:\\{.up.:true"})),
        Outcome::Up
    );
    assert_eq!(
        check(json!({"type": "json", "path": "$.db.up", "equals": true})),
        Outcome::Up
    );
    let reason = down_reason(check(json!({"type": "text", "text": "degraded"})));
    assert!(reason.contains("does not contain"), "{reason}");
}

#[test]
fn a_slow_server_is_down_after_the_time_out() {
    let address = serve_http(vec![None]);
    let started = std::time::Instant::now();
    let reason = down_reason(outcome(json!({"type": "http", "url": url(address, "/")})));
    assert!(reason.contains("no answer within 2 s"), "{reason}");
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn redirects_are_judged_by_status_unless_followed_and_then_stay_on_the_host() {
    let moved = |to: &str| answer(302, &format!("Location: {to}\r\n"), "");
    let address = serve_http(vec![moved("/final"), moved("/final"), answer(200, "", "")]);
    let plain = json!({"type": "http", "url": url(address, "/start")});
    assert_eq!(down_reason(outcome(plain)), "status 302");
    let followed = json!({"type": "http", "url": url(address, "/start"), "follow_redirects": true});
    assert_eq!(outcome(followed), Outcome::Up);
    let away = serve_http(vec![moved("http://example.org/")]);
    let elsewhere = json!({"type": "http", "url": url(away, "/"), "follow_redirects": true});
    assert!(down_reason(outcome(elsewhere)).contains("another host"));
}

#[test]
fn a_private_address_is_not_checked_unless_the_user_named_it() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    for target in [
        json!({"type": "http", "url": url(address, "/")}),
        json!({"type": "http", "url": format!("http://localhost:{}/", address.port())}),
        json!({"type": "tcp", "host": "127.0.0.1", "port": address.port()}),
        json!({"type": "certificate", "host": "localhost", "port": address.port()}),
        json!({"type": "ping", "host": "127.0.0.1"}),
        json!({"type": "http", "url": "http://169.254.169.254/latest/meta-data/"}),
        json!({"type": "http", "url": "http://[::ffff:10.0.0.1]/"}),
    ] {
        let found = run(&spec(target.clone(), false), &Net::public(), now());
        let reason = down_reason(found.result.outcome);
        assert!(
            reason.contains("allow private addresses"),
            "{target}: {reason}"
        );
    }
    let accepted = listener.accept().map(|_| ()).map_err(|error| error.kind());
    assert_eq!(accepted, Err(ErrorKind::WouldBlock), "nothing connected");
}

#[test]
fn a_tcp_check_is_up_when_the_port_accepts_and_down_when_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let open = listener.local_addr().unwrap().port();
    assert_eq!(
        outcome(json!({"type": "tcp", "host": "127.0.0.1", "port": open})),
        Outcome::Up
    );
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let reason = down_reason(outcome(
        json!({"type": "tcp", "host": "127.0.0.1", "port": closed}),
    ));
    assert!(
        reason.contains("refused") || reason.contains("timed out"),
        "{reason}"
    );
}

#[test]
fn a_dns_check_needs_the_name_to_resolve_to_the_expected_address() {
    let found = outcome(json!({"type": "dns", "name": "localhost"}));
    assert_eq!(found, Outcome::Up);
    let wrong = json!({"type": "dns", "name": "localhost", "expect": "192.0.2.1"});
    assert!(down_reason(outcome(wrong)).contains("does not resolve to 192.0.2.1"));
    let missing = outcome(json!({"type": "dns", "name": "no-such-host.invalid"}));
    assert!(matches!(missing, Outcome::Down { .. }), "{missing:?}");
}

#[test]
fn an_https_check_is_up_with_a_trusted_certificate_and_down_without() {
    let secs = now() / 1000;
    let cert = test_cert(secs - 86_400, secs + 90 * 86_400);
    let address = serve_tls(&cert, answer(200, "", "secure"), 2);
    let target = json!({
        "type": "http",
        "url": format!("https://localhost:{}/", address.port()),
        "body": {"type": "text", "text": "secure"}
    });
    let trusted = run(
        &spec(target.clone(), true),
        &Net::trusting(&cert.der),
        now(),
    );
    assert_eq!(trusted.result.outcome, Outcome::Up);
    let untrusted = run(&spec(target, true), &Net::public(), now());
    let reason = down_reason(untrusted.result.outcome);
    assert!(reason.starts_with("TLS failed"), "{reason}");
}

#[test]
fn a_certificate_check_reports_days_left_and_warns_ahead_of_time() {
    let secs = now() / 1000;
    let check = |cert: &crate::hub::testing::TestCert, warn_days: u32, net: &Net| {
        let address = serve_tls(cert, None, 1);
        let target = json!({
            "type": "certificate",
            "host": "localhost",
            "port": address.port(),
            "warn_days": warn_days
        });
        run(&spec(target, true), net, now())
    };
    let fine = test_cert(secs - 86_400, secs + 100 * 86_400 + 3_600);
    let measured = check(&fine, 14, &Net::trusting(&fine.der));
    assert_eq!(measured.result.outcome, Outcome::Up);
    assert_eq!(measured.days_left, Some(100));
    let soon = test_cert(secs - 86_400, secs + 5 * 86_400 + 3_600);
    let measured = check(&soon, 14, &Net::trusting(&soon.der));
    assert_eq!(measured.days_left, Some(5));
    assert!(down_reason(measured.result.outcome).contains("expires in 5 days"));
    let expired = test_cert(secs - 400 * 86_400, secs - 3 * 86_400 - 3_600);
    let measured = check(&expired, 14, &Net::trusting(&expired.der));
    assert_eq!(measured.days_left, Some(-4));
    assert!(down_reason(measured.result.outcome).contains("expired 4 days ago"));
    let stranger = check(&fine, 14, &Net::public());
    assert_eq!(stranger.days_left, Some(100), "read even when untrusted");
    assert!(down_reason(stranger.result.outcome).contains("not accepted"));
}

#[test]
fn the_der_walk_reads_a_certificate_made_at_run_time() {
    let cert = test_cert(1_700_000_000, 2_600_000_000);
    assert_eq!(
        senvakara_monitor_core::security::cert_not_after(&cert.der),
        Some(2_600_000_000)
    );
    assert_eq!(
        senvakara_monitor_core::security::utc_date(2_600_000_000),
        "2052-05-22"
    );
}

#[cfg(not(target_os = "linux"))]
#[test]
fn ping_is_not_run_off_linux() {
    let found = outcome(json!({"type": "ping", "host": "127.0.0.1"}));
    assert!(matches!(found, Outcome::NotRun { reason } if reason.contains("Linux")));
}

#[cfg(target_os = "linux")]
#[test]
fn ping_answers_or_says_what_the_host_must_allow() {
    match outcome(json!({"type": "ping", "host": "127.0.0.1"})) {
        Outcome::Up => {}
        Outcome::NotRun { reason } => assert!(reason.contains("ping_group_range"), "{reason}"),
        other => panic!("{other:?}"),
    }
}
