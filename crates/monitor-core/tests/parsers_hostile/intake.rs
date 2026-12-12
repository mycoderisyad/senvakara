//! Error intake: envelopes, compressed bodies, events, their grouping and
//! scrubbing, and the request head, on the envelopes of MON-SPIKE-06.

use std::io::Write;
use std::net::IpAddr;
use std::path::PathBuf;

use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use flate2::Compression;
use senvakara_monitor_core::envelope::{
    decide, decode_body, normalize_event, parse_auth_header, parse_dsn, parse_envelope, Encoding,
    Head, Limits, ProjectKey, RateLimiter,
};
use senvakara_monitor_core::grouping::{group, Issue};
use senvakara_monitor_core::scrub::{scrub_event, scrub_text};

use super::mutate::{debug_len, linear, run, text, Inputs, Rng};

const KEY: &str = "0123456789abcdef0123456789abcdef";

/// The recorded envelopes, decompressed, with LF line ends (a Windows
/// checkout may have turned them into CRLF, which breaks their lengths).
fn envelopes() -> Vec<Vec<u8>> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/test-fixtures/sentry-envelopes");
    [
        "go",
        "jvm-java-core",
        "nextjs-browser",
        "nextjs-server",
        "laravel",
    ]
    .iter()
    .map(|name| {
        let raw = std::fs::read(dir.join(format!("{name}.envelope"))).unwrap();
        String::from_utf8(raw)
            .unwrap()
            .replace("\r\n", "\n")
            .into_bytes()
    })
    .collect()
}

/// The event payloads of the recorded envelopes.
fn events() -> Vec<Vec<u8>> {
    envelopes()
        .iter()
        .filter_map(|body| {
            Some(
                parse_envelope(body, &Limits::default())
                    .ok()?
                    .event?
                    .to_vec(),
            )
        })
        .collect()
}

fn tiny_limits() -> Limits {
    Limits {
        max_body: 64,
        max_envelope: 128,
        max_event: 16,
        max_items: 1,
        max_header_line: 8,
        ..Limits::default()
    }
}

#[test]
fn hostile_envelopes_parse_or_are_refused_within_their_limits() {
    let bodies = envelopes();
    let seeds: Vec<&[u8]> = bodies.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0701, &seeds, 500).with([
        b"{}\n".to_vec(),
        b"{}\n{\"type\":\"event\",\"length\":0}\n\n".to_vec(),
        b"{}\n{\"type\":\"attachment\",\"length\":-1}\nx\n".to_vec(),
        b"{}\n{\"type\":\"attachment\",\"length\":1.5}\nx\n".to_vec(),
        [
            &b"{}\n"[..],
            &b"{\"type\":\"session\"}\n{}\n".repeat(100_000),
        ]
        .concat(),
    ]);
    run("envelope/parse_envelope", &inputs, linear, |input| {
        let normal = parse_envelope(input, &Limits::default());
        if let Ok(envelope) = &normal {
            let event = envelope.event.map_or(0, <[u8]>::len);
            assert!(event <= Limits::default().max_event);
        }
        debug_len(&normal) + debug_len(&parse_envelope(input, &tiny_limits()))
    });
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn zlib(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn deflate(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn hostile_compressed_bodies_inflate_at_most_to_the_envelope_cap() {
    let limits = Limits::default();
    let mut seeds = Vec::new();
    for body in envelopes() {
        seeds.extend([gzip(&body), zlib(&body), deflate(&body)]);
    }
    // Bombs: 4 MiB of zeros, twice the envelope cap, in each wrapping; a
    // gzip of a gzip bomb; and 50 000 empty gzip members back to back.
    let zeros = vec![0u8; 4 * 1024 * 1024];
    let bombs = [gzip(&zeros), zlib(&zeros), deflate(&zeros)];
    let nested = gzip(&bombs[0]);
    let members = gzip(b"").repeat(50_000);
    let seed_refs: Vec<&[u8]> = seeds.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0702, &seed_refs, 600)
        .with(bombs.iter().cloned())
        .with([nested, members]);
    let encodings = [Encoding::Identity, Encoding::Gzip, Encoding::Deflate];
    // Bound: the documented cap of an inflated body, for each encoding.
    let cap = encodings.len() * limits.max_envelope;
    run(
        "envelope/decode_body",
        &inputs,
        |_| cap,
        |input| {
            encodings
                .iter()
                .map(|encoding| {
                    match decode_body(
                        input,
                        *encoding,
                        limits.max_body.max(input.len()),
                        limits.max_envelope,
                    ) {
                        Ok(body) => body.len(),
                        Err(_) => 0,
                    }
                })
                .sum()
        },
    );
}

#[test]
fn hostile_events_normalize_group_and_scrub_within_bounds() {
    let payloads = events();
    assert!(payloads.len() >= 4, "the recorded envelopes carry events");
    let seeds: Vec<&[u8]> = payloads.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0703, &seeds, 500).with([
        br#"{"exception":{"values":[{"stacktrace":{"frames":[{"lineno":18446744073709551616,"colno":-1}]}}]}}"#
            .to_vec(),
        br#"{"timestamp":1e308,"fingerprint":["{{ default }}","{{default}}"],"level":"x"}"#.to_vec(),
        br#"{"timestamp":"9999-99-99T99:99:99Z","breadcrumbs":{"values":7},"tags":[[1,2]]}"#.to_vec(),
        format!(r#"{{"message":"{}"}}"#, "%s ".repeat(100_000)).into_bytes(),
    ]);
    let mut rng = Rng::new(0x5eed_0703);
    let ids = [
        None,
        Some("0123456789abcdef0123456789abcdef"),
        Some("\u{0}zz"),
    ];
    run(
        "envelope/normalize_event+grouping+scrub",
        &inputs,
        linear,
        |input| {
            let Ok(mut event) = normalize_event(input, *rng.pick(&ids)) else {
                return 0;
            };
            let grouping = group(&event);
            let (mut issue, notice) = Issue::open(&grouping, &event, *rng.pick(&[0, i64::MIN]));
            let again = issue.record(&event, i64::MAX);
            scrub_event(&mut event);
            let after = group(&event);
            debug_len(&event)
                + debug_len(&grouping)
                + debug_len(&issue)
                + debug_len(&(notice, again))
                + debug_len(&after)
        },
    );

    let inputs = Inputs::new(0x5eed_0704, &seeds, 300).with([
        b"password=hunter2 Authorization: Bearer abc.def.ghi 4111 1111 1111 1111".repeat(5_000),
        b"https://user:pass@example.com/?token=x&".repeat(10_000),
    ]);
    run("scrub/scrub_text", &inputs, linear, |input| {
        scrub_text(&text(input)).len()
    });
}

#[test]
fn hostile_heads_are_answered_and_never_reflected() {
    let auths: Vec<Vec<u8>> = [
        format!("Sentry sentry_version=7, sentry_key={KEY}, sentry_client=x/1"),
        format!("https://{KEY}@o0.ingest.example/1"),
        format!("/api/1/envelope/?sentry_key={KEY}&sentry_version=7"),
        format!("sentry sentry_key=\"{KEY}\",sentry_key={KEY}"),
    ]
    .into_iter()
    .map(String::into_bytes)
    .collect();
    let seeds: Vec<&[u8]> = auths.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0705, &seeds, 2000).with([
        b"/api/1/envelope/?"
            .iter()
            .copied()
            .chain(b"sentry_key=%zz&".repeat(30_000))
            .collect(),
        "Sentry \u{e9}".repeat(10).into_bytes(),
    ]);
    let keys = [ProjectKey {
        project_id: "1".to_owned(),
        public_key: KEY.to_owned(),
    }];
    let body = envelopes().remove(0);
    let mut limiter = RateLimiter::new();
    let mut now = 0u64;
    run(
        "envelope/parse_auth_header+parse_dsn+decide",
        &inputs,
        linear,
        |input| {
            let value = text(input);
            let auth = parse_auth_header(&value);
            let dsn = parse_dsn(&value);
            let head = Head {
                method: "POST",
                target: &value,
                client: IpAddr::from([198, 51, 100, 7]),
                x_sentry_auth: Some(&value),
                content_encoding: (input.len() % 3 == 0).then_some(value.as_str()),
                content_length: (input.len() % 5 == 0).then_some(u64::MAX),
            };
            now = now.wrapping_add(1_000);
            let decision = decide(&head, &body, &keys, &Limits::default(), &mut limiter, now);
            let answer = decision.answer();
            if value.contains("<script>") {
                assert!(
                    !answer.body.contains("<script>"),
                    "the body is not reflected"
                );
            }
            assert!(limiter.tracked() <= Limits::default().max_tracked);
            debug_len(&auth) + debug_len(&dsn) + debug_len(answer)
        },
    );
}
