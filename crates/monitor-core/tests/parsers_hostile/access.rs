//! Web server access logs: format detection, one line, a whole log read in
//! pieces into an aggregate and its report, and path keys.

use senvakara_monitor_core::access::{
    detect_format, normalize_path, parse_line, AccessAggregate, AccessFormat, AccessReader,
    AccessSignals, MAX_SERIES_BUCKETS,
};
use senvakara_monitor_core::logline::Timestamp;
use senvakara_monitor_core::logquery::TimeRange;

use super::mutate::{chunks, debug_len, fixture, linear, run, Inputs, Rng};

const FORMATS: [AccessFormat; 5] = [
    AccessFormat::Unknown,
    AccessFormat::NginxCombined,
    AccessFormat::NginxTimed,
    AccessFormat::NginxJson,
    AccessFormat::CaddyJson,
];

/// The documented cut of a path key ("the key is cut at 256 bytes").
const PATH_KEY_BYTES: usize = 256;

fn fixtures() -> Vec<Vec<u8>> {
    [
        "nginx-combined.txt",
        "nginx-timed.txt",
        "nginx-ubuntu-24.04.txt",
        "nginx.jsonl",
        "caddy.jsonl",
    ]
    .iter()
    .map(|name| fixture(&format!("access/{name}")))
    .collect()
}

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs).unwrap()
}

/// Aggregates over a real range around the fixtures (1440 days of one-day
/// buckets from 2024) and over the far ends of the timestamp range.
fn aggregates() -> Vec<AccessAggregate> {
    let width = i64::from(u32::MAX) * 1_000_000_000;
    let start = Timestamp::from_unix_nanos(i64::MIN);
    let far = TimeRange::new(start, Timestamp::from_unix_nanos(i64::MIN + 2 * width)).unwrap();
    vec![
        AccessAggregate::new(
            TimeRange::new(at(1_704_067_200), at(1_704_067_200 + 1440 * 86_400)).unwrap(),
            86_400,
        )
        .unwrap(),
        AccessAggregate::new(far, u32::MAX).unwrap(),
    ]
}

#[test]
fn single_access_lines_and_detection_survive_hostile_text() {
    let files = fixtures();
    let seeds: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0401, &seeds, 800).with([
        b"192.0.2.1 - - [31/Dec/9999:23:59:59 +2359] \"GET / HTTP/1.1\" 999 \
          18446744073709551616 \"-\" \"-\" rt=1e308 urt=\"-1\" host=\"x\"\n"
            .to_vec(),
        br#"{"time":"9999-12-31T23:59:59+23:59","status":65536,"request_time":1e308,"body_bytes_sent":-1}"#
            .to_vec(),
        br#"{"ts":1e308,"status":-1,"duration":1e308,"size":18446744073709551616,"request":{"uri":7}}"#
            .to_vec(),
    ]);
    run(
        "access/detect_format+parse_line",
        &inputs,
        linear,
        |input| {
            let lines: Vec<&[u8]> = input.split(|b| *b == b'\n').collect();
            let detected = detect_format(lines.iter().copied());
            let mut size = debug_len(&detected);
            for line in lines.iter().take(64) {
                for format in FORMATS {
                    size += debug_len(&parse_line(format, line));
                }
            }
            size
        },
    );
}

#[test]
fn a_hostile_log_read_in_pieces_gives_a_bounded_aggregate_and_report() {
    let files = fixtures();
    let seeds: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0402, &seeds, 300);
    let mut rng = Rng::new(0x5eed_0402);
    // Bound: linear, plus 1 KiB per series point of the two aggregates: a
    // report lists every bucket (at most `MAX_SERIES_BUCKETS`) even when
    // empty. Its top lists hold at most `TOP_CAPACITY` keys taken from the
    // input, so they are in the linear part.
    let bound = |input: &[u8]| linear(input) + 2 * MAX_SERIES_BUCKETS * 1024;
    run(
        "access/AccessReader+AccessAggregate::report",
        &inputs,
        bound,
        |input| {
            let mut size = 0;
            for mut aggregate in aggregates() {
                let format = *rng.pick(&FORMATS);
                let mut reader = AccessReader::new(format);
                if rng.below(3) == 0 {
                    reader = reader.starting_mid_line();
                }
                for piece in chunks(&mut rng, input) {
                    reader.push(piece, &mut aggregate);
                }
                let earliest = reader.earliest();
                let format = reader.finish(&mut aggregate);
                let copy = aggregate.clone();
                let merged = aggregate.merge(&copy);
                let rows = *rng.pick(&[0, 1, 10, usize::MAX]);
                let report = aggregate.report(rows);
                let range = aggregate.range();
                let window = TimeRange::new(
                    Timestamp::from_unix_nanos(i64::MIN),
                    Timestamp::from_unix_nanos(i64::MAX),
                )
                .unwrap();
                let signals = [
                    AccessSignals::read(&aggregate, range),
                    AccessSignals::read(&aggregate, window),
                ];
                size += debug_len(&earliest)
                    + debug_len(&format)
                    + debug_len(&merged)
                    + debug_len(&report)
                    + debug_len(&signals);
            }
            size
        },
    );
}

#[test]
fn path_keys_of_hostile_paths_stay_within_their_cut() {
    let files = fixtures();
    let mut paths: Vec<Vec<u8>> = Vec::new();
    for file in &files {
        for line in file.split(|b| *b == b'\n') {
            if let Ok(entry) = parse_line(AccessFormat::Unknown, line) {
                if let Some(request) = entry.request {
                    paths.push(request.path.into_bytes());
                }
            }
        }
    }
    paths.push(b"/users/8b1c3f0e-2a7d-4c1e-9f8a-0d5e4b3a2c19/orders/123.json".to_vec());
    paths.push(b"/a/0123456789abcdef0123/b/ab12cd34ef56ab12cd34ef56/".to_vec());
    let seeds: Vec<&[u8]> = paths.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0403, &seeds, 2000).with([
        b"/".repeat(100_000),
        b"/1".repeat(100_000),
        "/\u{e9}".repeat(100_000).into_bytes(),
        b"/a.".repeat(100_000),
    ]);
    // Bound: the documented cut of a key.
    run(
        "access/normalize_path",
        &inputs,
        |_| PATH_KEY_BYTES,
        |input| normalize_path(&String::from_utf8_lossy(input)).len(),
    );
}
