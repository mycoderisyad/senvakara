//! MON-IMPL-46 on hostile input: every request below is refused with its
//! documented status, or accepted without the bad part, and none panics.

use std::io::Write;
use std::net::IpAddr;

use flate2::write::GzEncoder;
use flate2::Compression;
use senvakara_monitor_core::envelope::{
    check_head, decide, Decision, Head, Limits, ProjectKey, RateLimiter, Reason,
};

const KEY: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const EVENT: &str = r#"{"exception":{"values":[{"type":"E","value":"v"}]}}"#;

fn keys() -> Vec<ProjectKey> {
    [KEY, OTHER]
        .into_iter()
        .map(|key| ProjectKey {
            project_id: "1".to_owned(),
            public_key: key.to_owned(),
        })
        .collect()
}

fn head(auth: Option<&'static str>) -> Head<'static> {
    Head {
        method: "POST",
        target: "/api/1/envelope/",
        client: IpAddr::from([203, 0, 113, 1]),
        x_sentry_auth: auth,
        content_encoding: None,
        content_length: None,
    }
}

const AUTH: Option<&str> =
    Some("Sentry sentry_version=7, sentry_key=0123456789abcdef0123456789abcdef");

fn send(head: &Head<'_>, body: &[u8]) -> Decision {
    decide(
        head,
        body,
        &keys(),
        &Limits::default(),
        &mut RateLimiter::new(),
        0,
    )
}

fn reason(decision: &Decision) -> Option<Reason> {
    match decision {
        Decision::Refuse { reason, .. } => Some(*reason),
        _ => None,
    }
}

fn envelope(items: &str) -> Vec<u8> {
    format!("{{}}\n{items}").into_bytes()
}

#[test]
fn a_plain_event_with_the_header_key_is_accepted() {
    let decision = send(
        &head(AUTH),
        &envelope(&format!("{{\"type\":\"event\"}}\n{EVENT}\n")),
    );
    assert!(matches!(decision, Decision::Accept(_)), "{decision:?}");
}

#[test]
fn truncated_and_mis_sized_envelopes_are_refused_with_400() {
    for items in [
        format!(
            "{{\"type\":\"event\",\"length\":{}}}\n{EVENT}",
            EVENT.len() + 1
        ),
        format!(
            "{{\"type\":\"event\",\"length\":{}}}\n{EVENT}\n",
            EVENT.len() - 1
        ),
        "{\"type\":\"attachment\",\"length\":18446744073709551615}\nabc\n".to_owned(),
        "{\"type\":\"attachment\",\"length\":1e30}\nabc\n".to_owned(),
        "{\"type\":\"event\",\"length\":3}\n{}".to_owned(),
        "{\"type\":\"event\"".to_owned(),
    ] {
        let decision = send(&head(AUTH), &envelope(&items));
        assert_eq!(decision.answer().status, 400, "{items}: {decision:?}");
    }
}

#[test]
fn a_huge_declared_event_length_is_refused_with_413_without_allocating() {
    let items = "{\"type\":\"event\",\"length\":9000000000000000000}\n{}\n";
    let decision = send(&head(AUTH), &envelope(items));
    assert_eq!(reason(&decision), Some(Reason::EventTooLarge));
    assert_eq!(decision.answer().status, 413);
}

#[test]
fn every_truncation_of_an_envelope_is_answered_without_a_panic() {
    let body = envelope(&format!(
        "{{\"type\":\"session\",\"length\":2}}\n{{}}\n{{\"type\":\"event\",\"length\":{}}}\n{EVENT}\n",
        EVENT.len()
    ));
    for end in 0..body.len() {
        let decision = send(&head(AUTH), body.get(..end).unwrap());
        assert!(matches!(decision.answer().status, 200 | 400), "{end}");
    }
    // Flipped bytes, from a fixed seed so a failure repeats.
    let mut seed = 0x2545_f491_u32;
    for _ in 0..2000 {
        let mut copy = body.clone();
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let at = seed as usize % copy.len();
        copy[at] = (seed >> 8) as u8;
        let status = send(&head(AUTH), &copy).answer().status;
        assert!(matches!(status, 200 | 400 | 403 | 413), "{at}");
    }
}

#[test]
fn ten_thousand_items_are_refused_with_413() {
    let items = "{\"type\":\"session\"}\n{}\n".repeat(10_000);
    let decision = send(&head(AUTH), &envelope(&items));
    assert_eq!(reason(&decision), Some(Reason::TooManyItems));
    assert_eq!(decision.answer().status, 413);
}

#[test]
fn a_deeply_nested_event_is_refused_with_400() {
    let deep = format!("{{\"extra\":{}}}", "[".repeat(200_000));
    let decision = send(
        &head(AUTH),
        &envelope(&format!("{{\"type\":\"event\"}}\n{deep}\n")),
    );
    assert_eq!(reason(&decision), Some(Reason::MalformedEvent));
}

#[test]
fn a_gzip_bomb_stops_at_the_cap() {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    let zeros = vec![b'\n'; 1024 * 1024];
    for _ in 0..16 {
        gzip.write_all(&zeros).unwrap();
    }
    let bomb = gzip.finish().unwrap();
    assert!(bomb.len() < Limits::default().max_body);
    let mut head = head(AUTH);
    head.content_encoding = Some("gzip");
    let decision = send(&head, &bomb);
    assert_eq!(reason(&decision), Some(Reason::EnvelopeTooLarge));
    assert_eq!(decision.answer().status, 413);
}

#[test]
fn invalid_utf8_is_refused_in_an_event_and_ignored_in_a_dropped_item() {
    let mut body = envelope("{\"type\":\"event\"}\n");
    body.extend_from_slice(b"{\"message\":\"\xff\xfe\"}\n");
    assert_eq!(
        reason(&send(&head(AUTH), &body)),
        Some(Reason::MalformedEvent)
    );
    let mut body = envelope("{\"type\":\"attachment\",\"length\":2}\n");
    body.extend_from_slice(b"\xff\xfe\n");
    assert!(matches!(send(&head(AUTH), &body), Decision::Accept(_)));
    let mut body = b"{\"x\":\"\xff\"}\n".to_vec();
    body.extend_from_slice(b"{\"type\":\"event\"}\n{}\n");
    assert_eq!(
        reason(&send(&head(AUTH), &body)),
        Some(Reason::MalformedEnvelope)
    );
}

#[test]
fn keys_that_disagree_are_refused_with_403() {
    let mut query = head(AUTH);
    query.target = "/api/1/envelope/?sentry_key=fedcba9876543210fedcba9876543210";
    let decision = send(&query, &envelope("{\"type\":\"session\"}\n{}\n"));
    assert_eq!(reason(&decision), Some(Reason::KeysDisagree));
    assert_eq!(decision.answer().status, 403);

    let with_dsn = format!(
        "{{\"dsn\":\"https://{OTHER}@example.invalid/1\"}}\n{{\"type\":\"event\"}}\n{EVENT}\n"
    );
    let decision = send(&head(AUTH), with_dsn.as_bytes());
    assert_eq!(reason(&decision), Some(Reason::KeysDisagree));
}

#[test]
fn the_dsn_alone_authenticates_but_not_for_another_project() {
    let body = format!(
        "{{\"dsn\":\"https://{KEY}@example.invalid/1\"}}\n{{\"type\":\"event\"}}\n{EVENT}\n"
    );
    assert!(matches!(
        send(&head(None), body.as_bytes()),
        Decision::Accept(_)
    ));
    let body = body.replace("invalid/1", "invalid/2");
    assert_eq!(
        reason(&send(&head(None), body.as_bytes())),
        Some(Reason::UnknownKey)
    );
}

#[test]
fn a_request_without_any_key_is_refused_with_403() {
    let decision = send(
        &head(None),
        &envelope(&format!("{{\"type\":\"event\"}}\n{EVENT}\n")),
    );
    assert_eq!(reason(&decision), Some(Reason::MissingKey));
    assert_eq!(decision.answer().status, 403);
}

#[test]
fn an_unknown_header_key_is_refused_before_the_body_is_read() {
    let head = head(Some("Sentry sentry_key=ffffffffffffffffffffffffffffffff"));
    let result = check_head(
        &head,
        &keys(),
        &Limits::default(),
        &mut RateLimiter::new(),
        0,
    );
    assert!(matches!(
        result,
        Err(Decision::Refuse {
            reason: Reason::UnknownKey,
            ..
        })
    ));
}

#[test]
fn an_announced_oversize_body_is_refused_before_it_is_read() {
    let mut head = head(AUTH);
    head.content_length = Some(1 << 40);
    let result = check_head(
        &head,
        &keys(),
        &Limits::default(),
        &mut RateLimiter::new(),
        0,
    );
    let Err(decision) = result else {
        panic!("accepted");
    };
    assert_eq!(reason(&decision), Some(Reason::BodyTooLarge));
    assert_eq!(decision.answer().status, 413);
}

#[test]
fn unknown_encodings_are_refused_with_400() {
    let mut head = head(AUTH);
    head.content_encoding = Some("br");
    let decision = send(&head, b"anything");
    assert_eq!(reason(&decision), Some(Reason::UnsupportedEncoding));
    assert_eq!(decision.answer().status, 400);
}

#[test]
fn an_address_over_its_rate_gets_429_for_every_category() {
    let limits = Limits {
        address_burst: 1,
        ..Limits::default()
    };
    let mut limiter = RateLimiter::new();
    let body = envelope("{\"type\":\"session\"}\n{}\n");
    let first = decide(&head(AUTH), &body, &keys(), &limits, &mut limiter, 0);
    assert_eq!(first.answer().status, 200);
    let second = decide(&head(AUTH), &body, &keys(), &limits, &mut limiter, 0);
    assert_eq!(second.answer().status, 429);
    assert_eq!(second.answer().header("Retry-After"), Some("1"));
    assert_eq!(
        second.answer().header("X-Sentry-Rate-Limits"),
        Some("1::key")
    );
    let later = decide(&head(AUTH), &body, &keys(), &limits, &mut limiter, 1000);
    assert_eq!(later.answer().status, 200);
}

#[test]
fn a_preflight_gets_the_cors_answer_and_other_paths_404() {
    let mut options = head(None);
    options.method = "OPTIONS";
    options.target = "/api/1/envelope";
    let decision = send(&options, b"");
    assert!(matches!(decision, Decision::Preflight(_)));
    let answer = decision.answer();
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.header("Access-Control-Expose-Headers"),
        Some("X-Sentry-Rate-Limits, Retry-After, X-Sentry-Error")
    );
    assert_eq!(
        answer.header("Access-Control-Allow-Methods"),
        Some("POST, OPTIONS")
    );

    let mut store = head(AUTH);
    store.target = "/api/1/store/";
    assert_eq!(send(&store, b"").answer().status, 404);
    let mut get = head(AUTH);
    get.method = "GET";
    assert_eq!(send(&get, b"").answer().status, 405);
}

#[test]
fn refusals_do_not_reflect_the_request() {
    let mut query = head(None);
    query.target = "/api/1/envelope/?sentry_key=<script>alert(1)</script>";
    let answer = send(&query, b"{}\n").answer().clone();
    assert_eq!(answer.status, 403);
    assert!(!answer.body.contains("script"));
    assert!(answer
        .headers
        .iter()
        .all(|(_, value)| !value.contains("script")));
}
