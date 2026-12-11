use super::*;
use crate::logline::{LineReader, LineSplitter, Origin, Position, RawLine};

const JOURNAL: &[u8] = include_bytes!("../../tests/fixtures/logs/journal.jsonl");
const CONTAINER: &[u8] = include_bytes!("../../tests/fixtures/logs/container.log");

/// 2026-12-11T10:00:00Z in seconds.
const TEN_OCLOCK: i64 = 1_796_983_200;

fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_nanos(secs * 1_000_000_000)
}

fn whole_day() -> TimeRange {
    TimeRange::new(at(TEN_OCLOCK - 36_000), at(TEN_OCLOCK + 50_400)).unwrap()
}

fn raw_lines(bytes: &[u8]) -> Vec<RawLine> {
    let mut splitter = LineSplitter::new();
    let mut lines = splitter.push(bytes);
    lines.extend(splitter.finish());
    lines
}

fn journal_lines() -> Vec<LogLine> {
    let mut reader = LineReader::journal(Origin::default());
    raw_lines(JOURNAL)
        .iter()
        .filter_map(|raw| reader.read(raw).ok())
        .collect()
}

fn find(query: &str) -> Vec<String> {
    let query = parse(query).unwrap();
    journal_lines()
        .into_iter()
        .filter(|line| query.matches(line))
        .map(|line| line.message)
        .collect()
}

fn error_of(query: &str) -> String {
    parse(query).unwrap_err().to_string()
}

#[test]
fn a_known_line_is_found_by_text_ignoring_case() {
    assert_eq!(
        find("PAYMENT"),
        ["ERROR payment worker crashed: timeout after 30s"]
    );
    assert_eq!(find("\"worker crashed\" timeout").len(), 1);
}

#[test]
fn a_known_line_is_found_by_level() {
    let errors = find("level=error");
    assert_eq!(errors.len(), 2);
    assert!(errors[0].starts_with("ERROR payment"));
    assert_eq!(find("level>=error").len(), 3);
    assert_eq!(find("level=warn,debug").len(), 3);
}

#[test]
fn a_known_line_is_found_by_source_labels() {
    assert_eq!(find("unit=ssh.service").len(), 1);
    assert_eq!(
        find("identifier=sshd /Failed password for (invalid user )?\\S+/").len(),
        1
    );
    assert_eq!(find("container=app-cache-1 slow").len(), 1);
    assert_eq!(find("source=journald").len(), 10);
    assert_eq!(find("source=file").len(), 0);
}

#[test]
fn negation_excludes_and_a_missing_label_is_not_equal() {
    assert_eq!(find("-level=info").len(), 6);
    assert_eq!(find("unit!=app.service").len(), 4);
    assert_eq!(find("-unit=app.service").len(), 4);
    assert_eq!(find("-timeout level=error").len(), 1);
    assert_eq!(find("-/^ERROR/ level=error").len(), 1);
}

#[test]
fn a_minimum_level_never_matches_unknown() {
    let mut reader = LineReader::container(Origin::default(), "web", None);
    let lines: Vec<LogLine> = raw_lines(CONTAINER)
        .iter()
        .filter_map(|raw| reader.read(raw).ok())
        .collect();
    let query = parse("level>=trace").unwrap();
    let unknown = lines.iter().filter(|l| l.level == Level::Unknown).count();
    assert!(unknown > 0);
    assert_eq!(
        lines.iter().filter(|l| query.matches(l)).count(),
        lines.len() - unknown
    );
}

#[test]
fn an_empty_query_matches_everything() {
    assert_eq!(find("").len(), 10);
    assert_eq!(find("   \t ").len(), 10);
}

#[test]
fn every_example_of_the_module_docs_parses() {
    for example in [
        "level>=warning timeout",
        "source=container container=web -healthcheck \"upstream timed out\"",
        "unit=ssh.service /Failed password for (invalid user )?\\S+/",
        "level=error,fatal -identifier=cron",
    ] {
        assert!(parse(example).is_ok(), "{example}");
    }
}

#[test]
fn errors_name_the_problem_and_its_column() {
    assert_eq!(error_of("timeout x=1"), "unknown label `x` at column 9");
    assert_eq!(
        error_of("level=error,boom"),
        "unknown level `boom` at column 13"
    );
    assert_eq!(error_of("a \"open"), "a quote is not closed at column 3");
    assert_eq!(
        error_of("/abc"),
        "a regular expression is not closed with `/` at column 1"
    );
    assert_eq!(
        error_of("x - y"),
        "`-` must be followed by what to leave out at column 3"
    );
    assert_eq!(
        error_of("\"a\"b"),
        "put a space after the closing quote or slash at column 4"
    );
    assert_eq!(error_of("host="), "label `host` needs a value at column 6");
    assert_eq!(
        error_of("source=disk"),
        "`disk` is not a value of `source` at column 8"
    );
    assert_eq!(
        error_of("unit>=a"),
        "`>=` works only with `level` at column 5"
    );
    assert_eq!(
        error_of("level>=info,error"),
        "`>=` takes one level at column 8"
    );
    assert_eq!(
        error_of("\"\""),
        "the text to search for is empty at column 1"
    );
    assert_eq!(error_of("é é x=1"), "unknown label `x` at column 5");
}

#[test]
fn an_unknown_label_hint_says_how_to_search_text_with_equals() {
    let error = parse("status=500").unwrap_err();
    assert!(error.kind.hint().unwrap().contains("in quotes"));
    assert_eq!(parse("\"status=500\"").unwrap().terms().len(), 1);
}

#[test]
fn query_size_limits_are_enforced() {
    let long = "a".repeat(MAX_QUERY_BYTES + 1);
    assert!(matches!(
        parse(&long).unwrap_err().kind,
        QueryErrorKind::TooLong { .. }
    ));
    let many = ["w"; MAX_TERMS + 1].join(" ");
    let error = parse(&many).unwrap_err();
    assert_eq!(error.kind, QueryErrorKind::TooManyTerms { max: MAX_TERMS });
    assert_eq!(error.column, MAX_TERMS * 2 + 1);
    let patterns = ["/a/"; MAX_PATTERNS + 1].join(" ");
    assert!(matches!(
        parse(&patterns).unwrap_err().kind,
        QueryErrorKind::TooManyPatterns { .. }
    ));
}

#[test]
fn hostile_regexes_fail_to_compile_instead_of_taking_memory() {
    for pattern in [
        "(a{1000}){1000}",
        "\\w{500}\\w{500}",
        &format!("{}a{}", "(".repeat(40), ")".repeat(40)),
        "(unclosed",
    ] {
        let error = Pattern::new(pattern).unwrap_err();
        assert!(
            matches!(error, QueryErrorKind::BadPattern(_)),
            "{pattern}: {error}"
        );
        assert!(!error.to_string().contains('\n'), "{error}");
    }
    let long = "a".repeat(MAX_PATTERN_BYTES + 1);
    assert_eq!(
        Pattern::new(&long).unwrap_err(),
        QueryErrorKind::PatternTooLong {
            max: MAX_PATTERN_BYTES
        }
    );
}

#[test]
fn a_backtracking_trap_runs_in_linear_time() {
    let query = parse("/(a*)*b/ /(a|aa)+$x/").unwrap();
    let line = LogLine {
        message: "a".repeat(crate::logline::MAX_MESSAGE_BYTES),
        ..journal_lines().remove(0)
    };
    assert!(!query.matches(&line));
}

#[test]
fn query_text_reads_back_to_the_same_query() {
    let text = "-host=web-01 file=\"/var/log/my app.log\" \"a \\\"quoted\\\" word\" \
                -\"--force\" \"status=500\" /a\\/b\\d+/ -/x/ level!=debug,info \
                -level>=error level>=warn c:\\path";
    let query = parse(text).unwrap();
    let again = parse(&query.to_text()).unwrap();
    assert_eq!(again, query);
    assert_eq!(query.terms().len(), 11);
}

#[test]
fn chips_build_the_same_query_as_typing() {
    let chips = Query::from_terms(vec![
        Term::new(Filter::label(Label::Unit, "app.service").unwrap()),
        Term::not(Filter::text("cache miss").unwrap()),
        Term::new(Filter::MinLevel(Level::Warning)),
        Term::new(Filter::Regex(Pattern::new("crash(ed)?").unwrap())),
    ])
    .unwrap();
    assert_eq!(
        chips.to_text(),
        "unit=app.service -\"cache miss\" level>=warning /crash(ed)?/"
    );
    assert_eq!(parse(&chips.to_text()).unwrap(), chips);
    assert!(Filter::label(Label::Stream, "stdin").is_err());
    assert!(Filter::text("").is_err());
}

#[test]
fn a_bounded_search_stops_at_the_scan_cap_and_can_resume() {
    let range = TimeRange::new(at(TEN_OCLOCK), at(TEN_OCLOCK + 1_000_000)).unwrap();
    let mut input = big_input(200_000);
    let mut reader = LineReader::container(Origin::default(), "web", None);
    let query = parse("level=error").unwrap();
    let limits = SearchLimits {
        max_scanned: 10_000,
        max_results: 100_000,
    };
    let page = search(input.by_ref(), &mut reader, &query, range, limits, None);
    assert_eq!(page.stop, Stop::ScanLimit);
    assert!(page.truncated());
    assert_eq!(page.scanned, 10_000);
    assert_eq!(page.lines.len(), 1_000);
    assert_eq!(page.resume, Some(Position::Time(at(TEN_OCLOCK + 9_999))));
    assert_eq!(input.next().map(|raw| raw.len), Some(50));
}

#[test]
fn a_large_search_is_cancelled_between_chunks() {
    let range = TimeRange::new(at(TEN_OCLOCK), at(TEN_OCLOCK + 1_000_000)).unwrap();
    let mut input = big_input(1_000_000);
    let mut reader = LineReader::container(Origin::default(), "web", None);
    let query = Query::default();
    let mut histogram = Histogram::new(range, 10);
    let limits = SearchLimits {
        max_scanned: 5_000,
        max_results: 5_000,
    };
    let mut scanned = 0;
    let mut chunks = 0;
    let cancel_after = 3;
    while chunks < cancel_after {
        let page = search(
            input.by_ref(),
            &mut reader,
            &query,
            range,
            limits,
            Some(&mut histogram),
        );
        scanned += page.scanned;
        chunks += 1;
    }
    assert_eq!(scanned, 15_000);
    assert_eq!(histogram.counts()[0].iter().sum::<u64>(), 15_000);
    assert!(input.next().is_some());
}

#[test]
fn the_result_cap_ends_a_search_and_out_of_range_lines_are_skipped() {
    let range = TimeRange::new(at(TEN_OCLOCK + 100), at(TEN_OCLOCK + 200)).unwrap();
    let mut reader = LineReader::container(Origin::default(), "web", None);
    let limits = SearchLimits {
        max_scanned: usize::MAX,
        max_results: 50,
    };
    let page = search(
        big_input(1_000),
        &mut reader,
        &Query::default(),
        range,
        limits,
        None,
    );
    assert_eq!(page.stop, Stop::ResultLimit);
    assert_eq!(page.scanned, 150);
    assert_eq!(page.lines[0].time, at(TEN_OCLOCK + 100));
}

#[test]
fn unreadable_lines_are_counted_and_the_search_goes_on() {
    let mut reader = LineReader::journal(Origin::default());
    let mut input = raw_lines(JOURNAL);
    input.insert(3, raw_lines(b"{broken\n").remove(0));
    input.insert(0, raw_lines(b"\x00\xff binary\n").remove(0));
    let limits = SearchLimits {
        max_scanned: 100,
        max_results: 100,
    };
    let page = search(
        input,
        &mut reader,
        &Query::default(),
        whole_day(),
        limits,
        None,
    );
    assert_eq!(
        (page.stop, page.unreadable, page.lines.len()),
        (Stop::EndOfInput, 2, 10)
    );
}

#[test]
fn count_over_time_fills_gaps_with_zeros_per_level() {
    let lines = journal_lines();
    let range = TimeRange::new(at(TEN_OCLOCK), at(TEN_OCLOCK + 20)).unwrap();
    let histogram = count_over_time(&lines, range, 4);
    assert_eq!(histogram.bucket_width_nanos(), 5_000_000_000);
    assert_eq!(histogram.bucket_start(1), at(TEN_OCLOCK + 5));
    let errors: Vec<u64> = histogram
        .counts()
        .iter()
        .map(|bucket| bucket[Level::Error.index()])
        .collect();
    assert_eq!(errors, [1, 1, 0, 0]);
    assert_eq!(histogram.counts()[3], [0; 7]);
    assert_eq!(histogram.total(Level::Info), 4);
}

#[test]
fn bucket_counts_are_clamped_and_lines_outside_are_ignored() {
    let range = TimeRange::new(at(0), at(10)).unwrap();
    assert_eq!(Histogram::new(range, 0).counts().len(), 1);
    assert_eq!(Histogram::new(range, 1_000_000).counts().len(), MAX_BUCKETS);
    let outside = count_over_time(&journal_lines(), range, 10);
    assert!(outside.counts().iter().all(|bucket| bucket == &[0; 7]));
    assert!(TimeRange::new(at(5), at(5)).is_none());
}

/// Container lines one second apart; every tenth says ERROR. Made lazily
/// so a million lines cost nothing until read.
fn big_input(count: i64) -> impl Iterator<Item = RawLine> {
    (0..count).map(|i| {
        let word = if i % 10 == 0 { "ERROR" } else { "INFO" };
        let text = format!("{} {word} line {i:07}", at(TEN_OCLOCK + i).to_rfc3339());
        RawLine {
            len: text.len() as u64 + 1,
            bytes: text.into_bytes(),
            cut: false,
        }
    })
}
