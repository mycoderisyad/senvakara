//! Log lines (`logline`) and the log filter language with its search
//! (`logquery`).

use senvakara_monitor_core::logline::{
    detect_level, leading_timestamp, parse_journal_json, FileClock, LineReader, LineSplitter,
    LogLine, Origin, Position, RawLine, Stream, Timestamp, MAX_MESSAGE_BYTES, MAX_RAW_LINE_BYTES,
};
use senvakara_monitor_core::logquery::{
    count_over_time, parse, search, Histogram, SearchLimits, TimeRange, MAX_BUCKETS,
};

use super::mutate::{chunks, debug_len, fixture, linear, per_line, run, text, Inputs, Rng};

/// Read times of a file reader: a real one and both ends of the range.
const READ_TIMES: [i64; 4] = [1_796_983_200_000_000_000, 0, i64::MIN, i64::MAX];

/// UTC offsets of a file reader, past any real one included.
const OFFSETS: [i32; 6] = [0, 25_200, -43_200, 86_400, i32::MAX, i32::MIN];

fn origin() -> Origin {
    Origin {
        host: "web-01".into(),
        app: "shop".into(),
        component: "api".into(),
    }
}

fn clock(rng: &mut Rng) -> FileClock {
    FileClock {
        read_time: Timestamp::from_unix_nanos(*rng.pick(&READ_TIMES)),
        utc_offset_secs: *rng.pick(&OFFSETS),
    }
}

/// The lines of `input` through a splitter fed in random pieces.
fn split(rng: &mut Rng, input: &[u8], max: usize) -> Vec<RawLine> {
    let mut splitter = LineSplitter::with_max(max);
    let mut lines = Vec::new();
    for piece in chunks(rng, input) {
        lines.extend(splitter.push(piece));
    }
    lines.extend(splitter.finish());
    lines
}

/// The memory a log line holds: its struct and the text it owns. Cheaper
/// to count than its `Debug` text, which matters on 100 000 lines.
fn line_bytes(line: &LogLine) -> usize {
    let labels = &line.labels;
    let owned = [
        &labels.unit,
        &labels.identifier,
        &labels.container,
        &labels.path,
    ]
    .iter()
    .map(|label| label.as_ref().map_or(0, String::len))
    .sum::<usize>();
    let cursor = match &line.position {
        Position::Cursor(cursor) => cursor.len(),
        _ => 0,
    };
    std::mem::size_of::<LogLine>()
        + line.message.len()
        + labels.host.len()
        + labels.app.len()
        + labels.component.len()
        + owned
        + cursor
}

/// Checks the caps a log line documents: the message, labels and path.
fn check_caps(line: &LogLine) {
    assert!(line.message.len() <= MAX_MESSAGE_BYTES, "message cap");
    let labels = &line.labels;
    for label in [&labels.unit, &labels.identifier, &labels.container] {
        assert!(label.as_ref().is_none_or(|l| l.len() <= 256), "label cap");
    }
    assert!(labels
        .path
        .as_ref()
        .is_none_or(|p| p.len() <= MAX_MESSAGE_BYTES));
}

#[test]
fn the_line_splitter_keeps_every_byte_accounted_for_in_any_pieces() {
    let fixtures = [
        fixture("logs/app.txt"),
        fixture("logs/journal.jsonl"),
        fixture("logs/container.txt"),
    ];
    let seeds: Vec<&[u8]> = fixtures.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0301, &seeds, 400);
    let mut rng = Rng::new(0x5eed_0301);
    run("logline/LineSplitter", &inputs, linear, |input| {
        let max = *rng.pick(&[0, 1, 16, 1024, MAX_RAW_LINE_BYTES]);
        let skip = match rng.below(3) {
            0 => rng.below(input.len() + 16) as u64,
            1 => u64::MAX,
            _ => 0,
        };
        let mut splitter = LineSplitter::with_max(max);
        splitter.skip(skip);
        let mut lines = Vec::new();
        for piece in chunks(&mut rng, input) {
            lines.extend(splitter.push(piece));
        }
        lines.extend(splitter.finish());
        let seen: u64 = lines.iter().map(|line| line.len).sum();
        assert_eq!(
            seen,
            (input.len() as u64).saturating_sub(skip),
            "bytes lost"
        );
        for line in &lines {
            assert!(line.bytes.len() <= max, "a line over the cap");
            assert!(!line.bytes.contains(&b'\n'), "a newline inside a line");
        }
        lines.iter().map(|line| line.bytes.len() + 32).sum()
    });
}

#[test]
fn journal_lines_survive_hostile_json() {
    let fixtures = [
        fixture("logs/journal.jsonl"),
        fixture("logs/journal-ubuntu-24.04.jsonl"),
        fixture("security/journal-fedora.jsonl"),
    ];
    let seeds: Vec<&[u8]> = fixtures.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0302, &seeds, 500).with([
        format!(
            r#"{{"__CURSOR":"c","__REALTIME_TIMESTAMP":"{}"}}"#,
            i64::MAX
        )
        .into_bytes(),
        br#"{"__CURSOR":"c","__REALTIME_TIMESTAMP":"1","MESSAGE":[[[[[[1]]]]]]}"#.to_vec(),
        format!(
            r#"{{"__CURSOR":"c","__REALTIME_TIMESTAMP":"1","MESSAGE":[{}]}}"#,
            vec!["255"; 30_000].join(",")
        )
        .into_bytes(),
    ]);
    let mut rng = Rng::new(0x5eed_0302);
    run(
        "logline/LineReader::journal+parse_journal_json",
        &inputs,
        per_line,
        |input| {
            let whole = parse_journal_json(input, &origin());
            let mut reader = LineReader::journal(origin());
            let mut size = debug_len(&whole);
            for raw in split(&mut rng, input, MAX_RAW_LINE_BYTES) {
                if let Ok(line) = reader.read(&raw) {
                    check_caps(&line);
                    size += line_bytes(&line);
                }
            }
            size
        },
    );
}

#[test]
fn container_and_file_lines_survive_hostile_text_and_clocks() {
    let fixtures = [
        fixture("logs/container.txt"),
        fixture("logs/container-ubuntu-24.04.txt"),
        fixture("logs/app.txt"),
        fixture("logs/nginx-error.txt"),
        fixture("logs/auth.txt"),
        fixture("logs/fail2ban.txt"),
    ];
    let seeds: Vec<&[u8]> = fixtures.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0303, &seeds, 500).with([
        b"9999-12-31T23:59:59.999999999999999+23:59 x\n".to_vec(),
        b"0000-01-01T00:00:00-23:59 x\n".to_vec(),
        b"Feb 29 23:59:60 host sshd[1]: x\n".to_vec(),
        b"2026-02-29 24:00:00,999 x\n".to_vec(),
    ]);
    let mut rng = Rng::new(0x5eed_0303);
    run(
        "logline/LineReader::container+file",
        &inputs,
        per_line,
        |input| {
            let stream = *rng.pick(&[None, Some(Stream::Stdout), Some(Stream::Stderr)]);
            let mut container = LineReader::container(origin(), "web", stream);
            let clock = clock(&mut rng);
            let start = *rng.pick(&[0, u64::MAX - 10]);
            let mut file = LineReader::file(
                origin(),
                "/var/log/app.log",
                clock,
                start,
                rng.below(2) == 0,
            );
            let mut size = 0;
            // The file reader calls `leading_timestamp` and `detect_level` on
            // every line; they are called directly on the first lines only, to
            // check what the reader does not show.
            for (index, raw) in split(&mut rng, input, MAX_RAW_LINE_BYTES)
                .iter()
                .enumerate()
            {
                if index < 64 {
                    let text = text(&raw.bytes);
                    if let Some((_, used)) = leading_timestamp(&text, &clock) {
                        assert!(used <= text.len(), "a timestamp longer than its line");
                    }
                    size += detect_level(&text).map_or(0, |level| level.name().len());
                }
                for reader in [&mut container, &mut file] {
                    if let Ok(line) = reader.read(raw) {
                        check_caps(&line);
                        size += line_bytes(&line) + line.time.to_rfc3339().len();
                    }
                }
            }
            size
        },
    );
}

const QUERIES: [&str; 8] = [
    "level>=warning timeout",
    "source=container container=web -healthcheck \"upstream timed out\"",
    r"unit=ssh.service /Failed password for (invalid user )?\S+/",
    "level=error,fatal -identifier=cron",
    r#""a \"quoted\" \\ phrase" -/x\/y/ stream=stderr file=/var/log/a.log"#,
    "host=web-01 app=shop component=api source=journald identifier=sshd",
    r"/(a*)*b/ /(a|aa)+$x/ /\w+\d+\s/",
    "level!=info unit!=nginx.service level=warn,error,unknown",
];

fn whole_range() -> TimeRange {
    TimeRange::new(
        Timestamp::from_unix_nanos(i64::MIN),
        Timestamp::from_unix_nanos(i64::MAX),
    )
    .unwrap()
}

#[test]
fn hostile_queries_parse_or_fail_and_search_stays_bounded() {
    let journal = fixture("logs/journal.jsonl");
    let raw = split(&mut Rng::new(1), &journal, MAX_RAW_LINE_BYTES);
    let seeds: Vec<&[u8]> = QUERIES.iter().map(|q| q.as_bytes()).collect();
    let inputs = Inputs::new(0x5eed_0304, &seeds, 1500);
    let mut rng = Rng::new(0x5eed_0304);
    run("logquery/parse+search", &inputs, linear, |input| {
        let Ok(query) = parse(&text(input)) else {
            return 0;
        };
        let again = parse(&query.to_text());
        assert!(again.is_ok(), "{query:?} does not parse back: {again:?}");
        let limits = SearchLimits {
            max_scanned: rng.below(64),
            max_results: rng.below(8),
        };
        let mut histogram = Histogram::new(whole_range(), rng.below(MAX_BUCKETS * 2));
        let mut reader = LineReader::journal(origin());
        let page = search(
            raw.iter().cloned(),
            &mut reader,
            &query,
            whole_range(),
            limits,
            Some(&mut histogram),
        );
        assert!(page.lines.len() <= limits.max_results.max(1));
        assert!(page.scanned <= limits.max_scanned);
        debug_len(&query) + debug_len(&page)
    });
}

#[test]
fn search_and_counts_over_hostile_log_files_stay_bounded() {
    let fixtures = [fixture("logs/app.txt"), fixture("logs/auth.txt")];
    let seeds: Vec<&[u8]> = fixtures.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0305, &seeds, 300);
    let queries: Vec<_> = QUERIES.iter().map(|q| parse(q).unwrap()).collect();
    let mut rng = Rng::new(0x5eed_0305);
    run(
        "logquery/search+count_over_time",
        &inputs,
        per_line,
        |input| {
            let query = rng.pick(&queries);
            let clock = clock(&mut rng);
            let mut reader = LineReader::file(origin(), "/var/log/app.log", clock, 0, false);
            let raw = split(&mut rng, input, MAX_RAW_LINE_BYTES);
            let limits = SearchLimits {
                max_scanned: usize::MAX,
                max_results: 10_000,
            };
            let buckets = *rng.pick(&[0, 1, 60, MAX_BUCKETS, usize::MAX]);
            let mut histogram = Histogram::new(whole_range(), buckets);
            let page = search(
                raw,
                &mut reader,
                query,
                whole_range(),
                limits,
                Some(&mut histogram),
            );
            let counts = count_over_time(&page.lines, whole_range(), buckets);
            assert!(counts.counts().len() <= MAX_BUCKETS);
            let last = counts.bucket_start(counts.counts().len());
            debug_len(&page) + counts.counts().len() * 8 + debug_len(&last)
        },
    );
}
