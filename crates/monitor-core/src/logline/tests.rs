use super::time::parse_rfc3339;
use super::*;

const JOURNAL: &[u8] = include_bytes!("../../tests/fixtures/logs/journal.jsonl");
const CONTAINER: &[u8] = include_bytes!("../../tests/fixtures/logs/container.txt");
const APP: &[u8] = include_bytes!("../../tests/fixtures/logs/app.txt");
const AUTH: &[u8] = include_bytes!("../../tests/fixtures/logs/auth.txt");
const NGINX: &[u8] = include_bytes!("../../tests/fixtures/logs/nginx-error.txt");
const FAIL2BAN: &[u8] = include_bytes!("../../tests/fixtures/logs/fail2ban.txt");

/// 2026-12-11T10:00:00Z in seconds.
const TEN_OCLOCK: i64 = 1_796_983_200;

fn at(secs: i64, nanos: i64) -> Timestamp {
    Timestamp::from_unix_nanos(secs * 1_000_000_000 + nanos)
}

fn origin() -> Origin {
    Origin {
        host: "web-01".into(),
        app: "shop".into(),
        component: "api".into(),
    }
}

fn utc_clock() -> FileClock {
    FileClock {
        read_time: at(TEN_OCLOCK + 3600, 0),
        utc_offset_secs: 0,
    }
}

fn read_all(reader: &mut LineReader, bytes: &[u8]) -> Vec<Result<LogLine, LineError>> {
    let mut splitter = LineSplitter::new();
    let mut raw = splitter.push(bytes);
    raw.extend(splitter.finish());
    raw.iter().map(|line| reader.read(line)).collect()
}

fn read_ok(reader: &mut LineReader, bytes: &[u8]) -> Vec<LogLine> {
    read_all(reader, bytes).into_iter().flatten().collect()
}

#[test]
fn the_reference_time_is_formatted_as_rfc3339_utc() {
    assert_eq!(
        at(TEN_OCLOCK, 123).to_rfc3339(),
        "2026-12-11T10:00:00.000000123Z"
    );
    assert_eq!(
        Timestamp::from_unix_nanos(-1).to_rfc3339(),
        "1969-12-31T23:59:59.999999999Z"
    );
    assert_eq!(at(0, 0).to_rfc3339(), "1970-01-01T00:00:00.000000000Z");
}

#[test]
fn rfc3339_reads_offsets_fractions_and_refuses_impossible_dates() {
    let ten = at(TEN_OCLOCK, 0);
    assert_eq!(parse_rfc3339("2026-12-11T10:00:00Z"), Some(ten));
    assert_eq!(parse_rfc3339("2026-12-11T17:00:00+07:00"), Some(ten));
    assert_eq!(
        parse_rfc3339("2026-12-11T10:00:00.5Z"),
        Some(at(TEN_OCLOCK, 500_000_000))
    );
    assert_eq!(
        parse_rfc3339("2026-12-11T10:00:00.1234567891234Z"),
        Some(at(TEN_OCLOCK, 123_456_789))
    );
    for bad in [
        "2026-02-30T10:00:00Z",
        "2026-13-01T10:00:00Z",
        "2026-12-11T24:00:00Z",
        "2026-12-11T10:00:00",
        "2026-12-11T10:00:00Zjunk",
        "",
    ] {
        assert_eq!(parse_rfc3339(bad), None, "{bad}");
    }
}

#[test]
fn every_journal_fixture_line_parses_with_cursor_time_and_labels() {
    let lines = read_ok(&mut LineReader::journal(origin()), JOURNAL);
    assert_eq!(lines.len(), 10);
    let first = &lines[0];
    assert_eq!(first.time, at(TEN_OCLOCK, 123_000));
    assert_eq!(first.labels.unit.as_deref(), Some("app.service"));
    assert_eq!(first.labels.identifier.as_deref(), Some("app"));
    assert_eq!(first.labels.kind, SourceKind::Journald);
    assert_eq!(first.labels.app, "shop");
    assert_eq!(first.level, Level::Info);
    assert!(matches!(&first.position, Position::Cursor(c) if c.starts_with("s=6f1c")));
}

#[test]
fn real_journalctl_and_docker_logs_output_of_ubuntu_24_04_parses() {
    // Captured on 2026-12-11 with the commands of `logquery` (journalctl
    // 255, Docker 29.10.2), addresses scrubbed.
    let journal = include_bytes!("../../tests/fixtures/logs/journal-ubuntu-24.04.jsonl");
    let results = read_all(&mut LineReader::journal(origin()), journal);
    assert_eq!(results.len(), 5);
    for line in &results {
        let line = line.as_ref().unwrap();
        assert_eq!(line.labels.unit.as_deref(), Some("ssh.service"));
        assert_eq!(line.labels.identifier.as_deref(), Some("sshd"));
        assert!(matches!(&line.position, Position::Cursor(c) if c.starts_with("s=")));
    }
    let docker = include_bytes!("../../tests/fixtures/logs/container-ubuntu-24.04.txt");
    let mut reader = LineReader::container(origin(), "app-web-1", Some(Stream::Stderr));
    let lines = read_ok(&mut reader, docker);
    assert_eq!(lines.len(), 5);
    assert!(lines.iter().all(|l| !l.time_inferred));
    assert!(lines[0].message.contains("[notice]"));
}

#[test]
fn a_journal_message_word_beats_the_stdout_priority() {
    let lines = read_ok(&mut LineReader::journal(origin()), JOURNAL);
    assert_eq!(lines[1].level, Level::Error);
    assert_eq!(lines[2].level, Level::Info);
    assert_eq!(lines[7].level, Level::Warning);
    assert_eq!(lines[7].labels.container.as_deref(), Some("app-cache-1"));
    assert_eq!(lines[8].level, Level::Debug);
    assert_eq!(lines[9].level, Level::Fatal);
}

#[test]
fn journal_messages_as_bytes_null_or_repeated_fields_are_read() {
    let lines = read_ok(&mut LineReader::journal(origin()), JOURNAL);
    assert_eq!(lines[4].message, "bin\u{FFFD}ary payload");
    assert_eq!(lines[4].level, Level::Warning);
    assert_eq!(lines[5].message, "");
    assert!(lines[5].truncated);
    assert_eq!(lines[5].level, Level::Error);
    assert_eq!(lines[6].message, "first value");
}

#[test]
fn broken_journal_lines_are_errors_and_never_panics() {
    let origin = origin();
    let cases: [&[u8]; 7] = [
        b"",
        b"{\"__CURSOR\":\"s=1\",\"__REALTIME_TIMES",
        b"[1,2,3]",
        b"{\"__CURSOR\":\"s=1\"}",
        b"{\"__REALTIME_TIMESTAMP\":\"12\"}",
        b"{\"__CURSOR\":\"s=1\",\"__REALTIME_TIMESTAMP\":\"99999999999999999999\"}",
        b"\xff\xfe\x00\x01binary",
    ];
    for case in cases {
        assert!(parse_journal_json(case, &origin).is_err());
    }
    let huge = vec![b'{'; MAX_RAW_LINE_BYTES + 1];
    assert!(matches!(
        parse_journal_json(&huge, &origin),
        Err(LineError::TooLong { .. })
    ));
}

#[test]
fn a_journal_line_cut_by_the_splitter_is_refused() {
    let mut splitter = LineSplitter::with_max(40);
    let raw = splitter.push(&JOURNAL[..JOURNAL.iter().position(|b| *b == b'\n').unwrap() + 1]);
    assert!(raw[0].cut);
    let mut reader = LineReader::journal(origin());
    assert_eq!(reader.read(&raw[0]), Err(LineError::Cut));
}

#[test]
fn container_lines_carry_nanoseconds_offsets_and_the_stream() {
    let mut reader = LineReader::container(origin(), "app-web-1", Some(Stream::Stderr));
    let results = read_all(&mut reader, CONTAINER);
    assert_eq!(results.len(), 6);
    let first = results[0].as_ref().unwrap();
    assert_eq!(first.time, at(TEN_OCLOCK, 123_456_789));
    assert_eq!(first.labels.stream, Some(Stream::Stderr));
    assert_eq!(first.labels.container.as_deref(), Some("app-web-1"));
    assert_eq!(first.level, Level::Unknown);
    assert_eq!(results[1].as_ref().unwrap().level, Level::Error);
    let json = results[2].as_ref().unwrap();
    assert_eq!(
        (json.time, json.level),
        (at(TEN_OCLOCK + 2, 500_000_000), Level::Info)
    );
    let offset = results[3].as_ref().unwrap();
    assert_eq!(
        (offset.time, offset.level),
        (at(TEN_OCLOCK + 3, 0), Level::Warning)
    );
    assert_eq!(results[4].as_ref().unwrap().message, "");
    assert_eq!(results[5], Err(LineError::NoTimestamp));
}

#[test]
fn a_carriage_return_from_a_tty_container_is_dropped() {
    let line =
        parse_container_line(b"2026-12-11T10:00:00Z hello\r\n", "web", None, &origin()).unwrap();
    assert_eq!(line.message, "hello");
    assert_eq!(line.labels.stream, None);
}

#[test]
fn file_timestamps_in_each_common_form_are_found() {
    let clock = utc_clock();
    let cases = [
        ("2026-12-11T10:00:00Z x", at(TEN_OCLOCK, 0), "x"),
        ("2026-12-11 10:00:00 +0100 x", at(TEN_OCLOCK - 3600, 0), "x"),
        (
            "2026-12-11 10:00:00,123 x",
            at(TEN_OCLOCK, 123_000_000),
            "x",
        ),
        (
            "2026/12/11 10:00:00 [error] x",
            at(TEN_OCLOCK, 0),
            "[error] x",
        ),
        ("Dec 11 10:00:00 host x", at(TEN_OCLOCK, 0), "host x"),
        (
            "Dec  1 10:00:00 host x",
            at(TEN_OCLOCK - 10 * 86_400, 0),
            "host x",
        ),
    ];
    for (line, want, rest) in cases {
        let (stamp, used) = leading_timestamp(line, &clock).unwrap();
        assert_eq!(stamp, want, "{line}");
        assert_eq!(line[used..].trim_start(), rest, "{line}");
    }
    for line in [
        "no time here",
        "2026-12-11",
        "Dez 11 10:00:00 x",
        "12:00:00 x",
    ] {
        assert_eq!(leading_timestamp(line, &clock), None, "{line}");
    }
}

#[test]
fn a_local_file_time_is_moved_to_utc_by_the_host_offset() {
    let clock = FileClock {
        read_time: at(TEN_OCLOCK, 0),
        utc_offset_secs: 7 * 3600,
    };
    let (stamp, _) = leading_timestamp("2026-12-11 17:00:00 x", &clock).unwrap();
    assert_eq!(stamp, at(TEN_OCLOCK, 0));
    let (dash, used) = leading_timestamp("2026-12-11 17:00:00 - app - x", &clock).unwrap();
    assert_eq!((dash, used), (at(TEN_OCLOCK, 0), 19));
}

#[test]
fn a_december_syslog_line_read_in_january_is_from_last_year() {
    let january = FileClock {
        read_time: at(TEN_OCLOCK + 25 * 86_400, 0),
        utc_offset_secs: 0,
    };
    let (stamp, _) = leading_timestamp("Dec 31 23:00:00 host x", &january).unwrap();
    assert_eq!(stamp.to_rfc3339(), "2026-12-31T23:00:00.000000000Z");
    let (stamp, _) = leading_timestamp("Jan  2 08:00:00 host x", &january).unwrap();
    assert_eq!(stamp.to_rfc3339(), "2027-01-02T08:00:00.000000000Z");
}

#[test]
fn a_stack_trace_keeps_the_time_of_its_first_line() {
    let mut reader = LineReader::file(origin(), "/srv/app/app.log", utc_clock(), 0, false);
    let lines = read_ok(&mut reader, APP);
    assert_eq!(lines.len(), 7);
    assert_eq!(lines[1].level, Level::Error);
    assert_eq!(lines[1].message, "- worker - ERROR - job 17 failed");
    for trace in &lines[2..5] {
        assert_eq!(trace.time, lines[1].time);
        assert!(trace.time_inferred);
    }
    assert_eq!(lines[5].time, at(TEN_OCLOCK + 6, 500_000_000));
    assert_eq!(lines[5].level, Level::Warning);
    assert_eq!(lines[6].level, Level::Info);
    assert_eq!(lines[6].labels.path.as_deref(), Some("/srv/app/app.log"));
}

#[test]
fn syslog_nginx_and_fail2ban_files_give_levels() {
    let read = |bytes| {
        read_ok(
            &mut LineReader::file(origin(), "/var/log/x", utc_clock(), 0, false),
            bytes,
        )
    };
    let auth = read(AUTH);
    assert_eq!(auth[0].level, Level::Unknown);
    assert_eq!(auth[1].level, Level::Error);
    assert!(!auth[2].time_inferred);
    let nginx = read(NGINX);
    assert_eq!(
        (nginx[0].level, nginx[1].level),
        (Level::Error, Level::Warning)
    );
    let fail2ban = read(FAIL2BAN);
    assert_eq!(
        (fail2ban[0].level, fail2ban[1].level),
        (Level::Info, Level::Warning)
    );
}

#[test]
fn a_line_without_time_before_any_other_takes_the_read_time() {
    let clock = utc_clock();
    let line = parse_file_line(b"plain words", "/x", &clock, None, 12, &origin());
    assert_eq!(line.time, clock.read_time);
    assert!(line.time_inferred);
    assert_eq!(line.position, Position::Offset(12));
}

#[test]
fn file_offsets_count_raw_bytes_and_a_window_skips_its_first_fragment() {
    let mut reader = LineReader::file(origin(), "/x", utc_clock(), 100, true);
    let results = read_all(&mut reader, b"ent\nsecond\r\nthird");
    assert_eq!(results[0], Err(LineError::PartialLine));
    assert_eq!(results[1].as_ref().unwrap().position, Position::Offset(112));
    assert_eq!(results[2].as_ref().unwrap().position, Position::Offset(117));
}

#[test]
fn levels_are_whole_words_in_the_head_of_the_message() {
    let cases = [
        ("ERROR something", Some(Level::Error)),
        ("[warn] something", Some(Level::Warning)),
        ("WARN: something", Some(Level::Warning)),
        ("<crit> something", Some(Level::Fatal)),
        ("app | (Debug) x", Some(Level::Debug)),
        ("errors were counted", None),
        ("information only", None),
        ("one two three four five error", None),
        ("{\"severity\":\"ERROR\"}", Some(Level::Error)),
        ("{\"level\":50,\"msg\":\"x\"}", Some(Level::Error)),
        ("{\"level\":7}", None),
        ("{\"msg\":\"ERROR inside\"}", None),
        ("ts=1 lvl=\"warn\" msg=x", Some(Level::Warning)),
        ("Level=Info msg=x", Some(Level::Info)),
        ("", None),
    ];
    for (message, want) in cases {
        assert_eq!(detect_level(message), want, "{message}");
    }
}

#[test]
fn an_oversize_message_is_cut_at_a_character_boundary() {
    let mut long = "é".repeat(MAX_MESSAGE_BYTES);
    long.insert(0, 'a');
    let line = parse_file_line(long.as_bytes(), "/x", &utc_clock(), None, 0, &origin());
    assert!(line.truncated);
    assert!(line.message.len() <= MAX_MESSAGE_BYTES);
    assert!(line.message.ends_with('é'));
    assert!(!line.message.contains('\u{FFFD}'));
}

#[test]
fn invalid_utf8_becomes_replacement_marks_within_the_cap() {
    let bad = vec![0xFF; MAX_MESSAGE_BYTES];
    let line = parse_file_line(&bad, "/x", &utc_clock(), None, 0, &origin());
    assert!(line.truncated);
    assert!(line.message.len() <= MAX_MESSAGE_BYTES);
    assert!(line.message.chars().all(|c| c == '\u{FFFD}'));
}

#[test]
fn the_splitter_drops_the_rest_of_a_long_line_and_keeps_its_length() {
    let mut splitter = LineSplitter::with_max(4);
    let mut lines = splitter.push(b"abcdefgh");
    lines.extend(splitter.push(b"ij\nxy\n"));
    assert_eq!(lines.len(), 2);
    assert_eq!(
        (lines[0].bytes.as_slice(), lines[0].len, lines[0].cut),
        (&b"abcd"[..], 11, true)
    );
    assert_eq!(
        (lines[1].bytes.as_slice(), lines[1].len, lines[1].cut),
        (&b"xy"[..], 3, false)
    );
    assert_eq!(splitter.finish(), None);
}

#[test]
fn the_splitter_skips_a_prefix_across_chunks() {
    let mut splitter = LineSplitter::new();
    splitter.skip(5);
    assert!(splitter.push(b"abc").is_empty());
    let lines = splitter.push(b"de\nfg\n");
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].bytes, b"");
    assert_eq!(lines[1].bytes, b"fg");
}

#[test]
fn empty_input_gives_no_lines() {
    let mut splitter = LineSplitter::new();
    assert!(splitter.push(b"").is_empty());
    assert_eq!(splitter.finish(), None);
}
