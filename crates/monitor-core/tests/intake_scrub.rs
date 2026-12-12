//! MON-IMPL-48 pass line for scrubbing: addresses, cookies and
//! authorisation headers are absent from what is stored.

use std::path::PathBuf;

use senvakara_monitor_core::envelope::{normalize_event, parse_envelope, Event, Limits};
use senvakara_monitor_core::scrub::scrub_event;
use serde_json::json;

const SECRETS: [&str; 14] = [
    "198.51.100.23",
    "203.0.113.50",
    "192.0.2.77",
    "sid=s3ss10n",
    "s3ss10n",
    "Basic dXNlcjpwYXNz",
    "dXNlcjpwYXNz",
    "hunter2",
    "tok_live_123456",
    "sk_live_abcdef",
    "4111111111111111",
    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln",
    "db-pass",
    "csrf-value",
];

fn hostile_event() -> Event {
    let payload = json!({
        "event_id": "9ec79c33ec9942ab8353589fcb2e04dc",
        "user": {"id": "42", "email": "ada@example.org", "ip_address": "198.51.100.23",
            "data": {"password": "hunter2"}},
        "request": {
            "url": "https://admin:db-pass@shop.example/pay?token=tok_live_123456&item=7",
            "query_string": "api_key=sk_live_abcdef&page=2",
            "cookies": {"sid": "s3ss10n"},
            "headers": [
                ["Cookie", "sid=s3ss10n"],
                ["Authorization", "Basic dXNlcjpwYXNz"],
                ["X-Forwarded-For", "203.0.113.50"],
                ["X-Real-IP", "203.0.113.50"],
                ["X-Csrf-Token", "csrf-value"],
                ["User-Agent", "curl/8.21.0"]
            ],
            "env": {"REMOTE_ADDR": "192.0.2.77", "SERVER_NAME": "shop"},
            "data": {"card_number": "4111111111111111", "qty": 1}
        },
        "extra": {"jwt": "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln", "cart": [1, 2]},
        "contexts": {"auth": {"token": "tok_live_123456"}, "os": {"name": "linux"}},
        "tags": {"session_id": "s3ss10n", "region": "eu"},
        "breadcrumbs": [{"message": "login password=hunter2", "data": {"Authorization": "x"}}],
        "exception": {"values": [{"type": "E",
            "value": "connect failed: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln",
            "stacktrace": {"frames": [{"function": "pay", "in_app": true,
                "context_line": "secret = \"sk_live_abcdef\"",
                "vars": {"password": "hunter2", "amount": 5}}]}}]}
    });
    normalize_event(payload.to_string().as_bytes(), None).unwrap()
}

fn stored(event: &Event) -> String {
    serde_json::to_string(event).unwrap()
}

#[test]
fn addresses_cookies_and_credentials_are_absent_from_what_is_stored() {
    let mut event = hostile_event();
    let before = stored(&event);
    assert!(SECRETS.iter().any(|secret| before.contains(secret)));
    scrub_event(&mut event);
    let after = stored(&event);
    for secret in SECRETS {
        assert!(!after.contains(secret), "{secret} survived: {after}");
    }
    let request = event.request.as_ref().unwrap();
    let names: Vec<&str> = request
        .headers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        names,
        ["Cookie", "Authorization", "X-Csrf-Token", "User-Agent"]
    );
    assert!(request.env.iter().all(|(name, _)| name != "REMOTE_ADDR"));
    assert_eq!(event.user.as_ref().unwrap().ip_address, None);
}

#[test]
fn what_is_kept_on_purpose_survives() {
    let mut event = hostile_event();
    scrub_event(&mut event);
    let after = stored(&event);
    for kept in [
        "ada@example.org",
        "curl/8.21.0",
        "item=7",
        "page=2",
        "\"region\"",
        "linux",
        "shop.example",
    ] {
        assert!(after.contains(kept), "{kept} was removed: {after}");
    }
    assert_eq!(event.user.unwrap().id.as_deref(), Some("42"));
}

#[test]
fn the_recorded_server_events_lose_their_client_address() {
    for name in ["nextjs-server", "laravel", "nextjs-browser"] {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/test-fixtures/sentry-envelopes")
            .join(format!("{name}.envelope"));
        let text = String::from_utf8(std::fs::read(path).unwrap())
            .unwrap()
            .replace("\r\n", "\n");
        let envelope = parse_envelope(text.as_bytes(), &Limits::default()).unwrap();
        let mut event =
            normalize_event(envelope.event.unwrap(), envelope.event_id.as_deref()).unwrap();
        scrub_event(&mut event);
        if let Some(user) = &event.user {
            assert_eq!(user.ip_address, None, "{name}");
        }
        let after = stored(&event);
        // The DSN public key travels in the baggage header of Next.js.
        assert!(
            !after.contains("public_key=aabbccddeeff00112233445566778899"),
            "{name}"
        );
        assert!(event.exceptions.last().unwrap().value.is_some(), "{name}");
    }
}
