//! MON-IMPL-46 pass line on the envelopes recorded in MON-SPIKE-06: every
//! fixture is accepted and yields the expected event; malformed, oversize,
//! over-rate and wrong-key requests get the documented answer and nothing
//! to store.

use std::io::Write;
use std::net::IpAddr;
use std::path::PathBuf;

use flate2::write::GzEncoder;
use flate2::Compression;
use senvakara_monitor_core::envelope::{
    decide, Decision, Head, Level, Limits, ProjectKey, RateLimiter, Reason,
};
use serde_json::Value;

/// One recorded request: the head fields and the body as sent.
struct Fixture {
    method: String,
    target: String,
    auth: Option<String>,
    encoding: Option<String>,
    body: Vec<u8>,
}

impl Fixture {
    fn head(&self) -> Head<'_> {
        Head {
            method: &self.method,
            target: &self.target,
            client: IpAddr::from([203, 0, 113, 9]),
            x_sentry_auth: self.auth.as_deref(),
            content_encoding: self.encoding.as_deref(),
            content_length: Some(self.body.len() as u64),
        }
    }
}

fn fixture(name: &str) -> Fixture {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/test-fixtures/sentry-envelopes");
    let request: Value =
        serde_json::from_slice(&std::fs::read(dir.join(format!("{name}.request.json"))).unwrap())
            .unwrap();
    // The repository holds these files with LF endings; a Windows checkout
    // with core.autocrlf turns them into CRLF, which breaks declared lengths.
    let raw = std::fs::read(dir.join(format!("{name}.envelope"))).unwrap();
    let envelope = String::from_utf8(raw).unwrap().replace("\r\n", "\n");
    let header = |key: &str| request["headers"][key].as_str().map(str::to_owned);
    let encoding = header("content-encoding");
    let body = match encoding.as_deref() {
        // The fixture is the decompressed body; send it the way it came.
        Some("gzip") => {
            let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
            gzip.write_all(envelope.as_bytes()).unwrap();
            gzip.finish().unwrap()
        }
        _ => envelope.into_bytes(),
    };
    Fixture {
        method: request["method"].as_str().unwrap().to_owned(),
        target: request["target"].as_str().unwrap().to_owned(),
        auth: header("x-sentry-auth"),
        encoding,
        body,
    }
}

fn keys() -> Vec<ProjectKey> {
    [
        "0123456789abcdef0123456789abcdef",
        "00112233445566778899aabbccddeeff",
        "fedcba9876543210fedcba9876543210",
        "aabbccddeeff00112233445566778899",
    ]
    .into_iter()
    .map(|key| ProjectKey {
        project_id: "1".to_owned(),
        public_key: key.to_owned(),
    })
    .collect()
}

fn run(fixture: &Fixture, keys: &[ProjectKey]) -> Decision {
    let mut limiter = RateLimiter::new();
    decide(
        &fixture.head(),
        &fixture.body,
        keys,
        &Limits::default(),
        &mut limiter,
        0,
    )
}

const EXPECTED: [(&str, &str, &str, usize, &str, Level); 5] = [
    (
        "go",
        "runtime.plainError",
        "assignment to entry in nil map",
        3,
        "go",
        Level::Fatal,
    ),
    (
        "jvm-java-core",
        "IllegalStateException",
        "spike jvm unhandled exception",
        2,
        "java",
        Level::Fatal,
    ),
    (
        "laravel",
        "RuntimeException",
        "spike laravel unhandled exception",
        61,
        "php",
        Level::Error,
    ),
    (
        "nextjs-browser",
        "Error",
        "spike nextjs browser unhandled exception",
        2,
        "javascript",
        Level::Error,
    ),
    (
        "nextjs-server",
        "Error",
        "spike nextjs server unhandled exception",
        10,
        "node",
        Level::Error,
    ),
];

#[test]
fn every_recorded_sdk_envelope_is_accepted_with_its_event() {
    for (name, ty, value, frames, platform, level) in EXPECTED {
        let decision = run(&fixture(name), &keys());
        let Decision::Accept(accepted) = &decision else {
            panic!("{name}: {decision:?}");
        };
        let event = accepted.event.as_ref().unwrap();
        let raised = event.exceptions.last().unwrap();
        assert_eq!(raised.ty.as_deref(), Some(ty), "{name}");
        assert_eq!(raised.value.as_deref(), Some(value), "{name}");
        assert_eq!(raised.frames.len(), frames, "{name}");
        assert_eq!(event.platform, platform, "{name}");
        assert_eq!(event.level, level, "{name}");
        assert!(event.timestamp_ms.is_some(), "{name}");
        assert_eq!(accepted.answer.status, 200);
        assert_eq!(
            accepted.answer.body,
            format!("{{\"id\":\"{}\"}}", event.event_id)
        );
        assert_eq!(
            accepted.answer.header("Access-Control-Allow-Origin"),
            Some("*")
        );
    }
}

#[test]
fn the_php_event_takes_its_id_from_the_envelope_header() {
    let Decision::Accept(accepted) = run(&fixture("laravel"), &keys()) else {
        panic!("laravel refused");
    };
    let event = accepted.event.unwrap();
    assert_eq!(event.event_id, "f242fbc5e6404524829e2261e9d1ba09");
    let request = event.request.unwrap();
    assert_eq!(request.method.as_deref(), Some("GET"));
    assert!(!event.breadcrumbs.is_empty());
}

#[test]
fn go_and_java_timestamps_agree_with_their_offsets() {
    let event = |name| match run(&fixture(name), &keys()) {
        Decision::Accept(accepted) => accepted.event.unwrap(),
        other => panic!("{other:?}"),
    };
    // 2026-12-11T15:07:30.7556087+07:00 is 08:07:30.755 UTC.
    assert_eq!(event("go").timestamp_ms, Some(1_796_976_450_755));
    assert_eq!(event("jvm-java-core").timestamp_ms, Some(1_796_978_005_275));
}

#[test]
fn a_wrong_key_is_refused_with_403() {
    let only_other = vec![ProjectKey {
        project_id: "1".to_owned(),
        public_key: "ffffffffffffffffffffffffffffffff".to_owned(),
    }];
    for (name, ..) in EXPECTED {
        let decision = run(&fixture(name), &only_other);
        assert!(
            matches!(
                decision,
                Decision::Refuse {
                    reason: Reason::UnknownKey,
                    ..
                }
            ),
            "{name}: {decision:?}"
        );
        assert_eq!(decision.answer().status, 403);
    }
}

#[test]
fn malformed_and_oversize_bodies_are_refused_with_400_and_413() {
    let mut broken = fixture("go");
    broken.body.truncate(broken.body.len() - 10);
    let decision = run(&broken, &keys());
    assert!(matches!(
        decision,
        Decision::Refuse {
            reason: Reason::MalformedEnvelope,
            ..
        }
    ));
    assert_eq!(decision.answer().status, 400);

    let laravel = fixture("laravel");
    let limits = Limits {
        max_envelope: 10_000,
        ..Limits::default()
    };
    let decision = decide(
        &laravel.head(),
        &laravel.body,
        &keys(),
        &limits,
        &mut RateLimiter::new(),
        0,
    );
    assert!(matches!(
        decision,
        Decision::Refuse {
            reason: Reason::EnvelopeTooLarge,
            ..
        }
    ));
    assert_eq!(decision.answer().status, 413);
}

#[test]
fn an_over_rate_key_gets_429_with_both_headers() {
    let go = fixture("go");
    let limits = Limits {
        key_burst: 2,
        key_per_minute: 1,
        ..Limits::default()
    };
    let mut limiter = RateLimiter::new();
    let mut last = None;
    for _ in 0..3 {
        last = Some(decide(
            &go.head(),
            &go.body,
            &keys(),
            &limits,
            &mut limiter,
            0,
        ));
    }
    let decision = last.unwrap();
    assert!(matches!(
        decision,
        Decision::Refuse {
            reason: Reason::KeyRateLimited { .. },
            ..
        }
    ));
    let answer = decision.answer();
    assert_eq!(answer.status, 429);
    assert_eq!(answer.header("Retry-After"), Some("60"));
    assert_eq!(
        answer.header("X-Sentry-Rate-Limits"),
        Some("60:error;default:key")
    );
}
