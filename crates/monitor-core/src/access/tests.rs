//! Parsers and format detection. The fixtures under
//! `tests/fixtures/access/` are hand-written from the nginx
//! `ngx_http_log_module` and Caddy `log` documentation, not captured from a
//! server, except `nginx-ubuntu-24.04.txt`, a scrubbed real log.

use super::*;

const COMBINED: &[u8] = include_bytes!("../../tests/fixtures/access/nginx-combined.txt");
const TIMED: &[u8] = include_bytes!("../../tests/fixtures/access/nginx-timed.txt");
const NGINX_JSON: &[u8] = include_bytes!("../../tests/fixtures/access/nginx.jsonl");
const CADDY: &[u8] = include_bytes!("../../tests/fixtures/access/caddy.jsonl");

/// 2026-12-11T10:00:00Z in seconds.
const TEN_OCLOCK: i64 = 1_796_983_200;

fn at(secs: i64, millis: i64) -> Timestamp {
    Timestamp::from_unix_nanos((TEN_OCLOCK + secs) * 1_000_000_000 + millis * 1_000_000)
}

fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split(|b| *b == b'\n').collect()
}

fn parsed(format: AccessFormat, bytes: &[u8]) -> Vec<Result<AccessEntry, AccessLineError>> {
    lines(bytes)
        .into_iter()
        .map(|line| parse_line(format, line))
        .filter(|result| *result != Err(AccessLineError::NotAccess))
        .collect()
}

fn entry(format: AccessFormat, line: &str) -> AccessEntry {
    match parse_line(format, line.as_bytes()) {
        Ok(entry) => entry,
        Err(error) => panic!("{line}: {error}"),
    }
}

#[test]
fn a_combined_line_reads_into_every_field() {
    let line = r#"192.0.2.10 - bob [11/Dec/2026:10:00:05 +0000] "GET /users/123?tab=1 HTTP/1.1" 200 512 "https://example.com/start?token=secret" "curl/8.5.0""#;
    let entry = entry(AccessFormat::NginxCombined, line);
    assert_eq!(entry.format, AccessFormat::NginxCombined);
    assert_eq!(entry.time, at(5, 0));
    let request = entry.request.expect("a request line");
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/users/123");
    assert!(request.has_query);
    assert_eq!(request.protocol.as_deref(), Some("HTTP/1.1"));
    assert_eq!(entry.status, 200);
    assert_eq!(entry.bytes_sent, Some(512));
    assert_eq!(entry.client, "192.0.2.10");
    assert_eq!(entry.referrer.as_deref(), Some("https://example.com/start"));
    assert_eq!(entry.user_agent.as_deref(), Some("curl/8.5.0"));
    assert_eq!(entry.host, None);
    assert_eq!(entry.request_time_ms, None);
    assert_eq!(entry.upstream_time_ms, None);
}

#[test]
fn a_local_time_offset_is_turned_into_utc() {
    let line = r#"192.0.2.10 - - [11/Dec/2026:17:01:30 +0700] "GET /ws HTTP/1.1" 101 0 "-" "-""#;
    assert_eq!(entry(AccessFormat::NginxCombined, line).time, at(90, 0));
    let bad = r#"192.0.2.10 - - [11/Dec/2026:17:01:30 +07x0] "GET / HTTP/1.1" 200 0 "-" "-""#;
    assert!(parse_line(AccessFormat::NginxCombined, bad.as_bytes()).is_err());
}

#[test]
fn an_ipv6_client_is_kept_whole() {
    let line =
        r#"2001:db8::7 - - [11/Dec/2026:10:00:40 +0000] "POST /api HTTP/2.0" 201 64 "-" "-""#;
    assert_eq!(
        entry(AccessFormat::NginxCombined, line).client,
        "2001:db8::7"
    );
}

#[test]
fn escaped_quotes_in_a_quoted_field_are_read_in_both_forms() {
    let hex =
        r#"192.0.2.1 - - [11/Dec/2026:10:00:00 +0000] "GET / HTTP/1.1" 200 1 "-" "a \x22b\x22 c""#;
    let slash =
        r#"192.0.2.1 - - [11/Dec/2026:10:00:00 +0000] "GET / HTTP/1.1" 200 1 "-" "a \"b\" c \\ d""#;
    // `escape=none`: a quote not followed by a space stays in the value.
    let none = r#"192.0.2.1 - - [11/Dec/2026:10:00:00 +0000] "GET / HTTP/1.1" 200 1 "-" "a"b c""#;
    let agent = |line| entry(AccessFormat::NginxCombined, line).user_agent;
    assert_eq!(agent(hex).as_deref(), Some(r#"a "b" c"#));
    assert_eq!(agent(slash).as_deref(), Some(r#"a "b" c \ d"#));
    assert_eq!(agent(none).as_deref(), Some(r#"a"b c"#));
}

#[test]
fn a_garbage_request_line_is_a_malformed_request_not_an_error() {
    for request in [
        r"\x16\x03\x01\x02\x00\x01\x00\x01\xFC\x03\x03",
        "-",
        "",
        "GET",
        "get / HTTP/1.1",
        "GET / HTTP/1.1 extra",
        "GET / FTP/1.0",
        "GET \\x00 HTTP/1.1",
        "GETGETGETGETGETGETGETGETGET / HTTP/1.1",
    ] {
        let line =
            format!(r#"198.51.100.4 - - [11/Dec/2026:10:01:02 +0000] "{request}" 400 150 "-" "-""#);
        let entry = entry(AccessFormat::NginxCombined, &line);
        assert_eq!(entry.request, None, "{request}");
        assert_eq!(entry.status, 400);
    }
}

#[test]
fn absolute_connect_and_http09_targets_are_requests() {
    let line = |request: &str| {
        format!(r#"192.0.2.1 - - [11/Dec/2026:10:00:00 +0000] "{request}" 400 0 "-" "-""#)
    };
    let path = |request: &str| {
        entry(AccessFormat::NginxCombined, &line(request))
            .request
            .map(|request| (request.path, request.protocol))
    };
    assert_eq!(
        path("GET http://example.com/a?b HTTP/1.1"),
        Some(("/a".into(), Some("HTTP/1.1".into())))
    );
    assert_eq!(
        path("CONNECT example.com:443 HTTP/1.1"),
        Some(("example.com:443".into(), Some("HTTP/1.1".into())))
    );
    assert_eq!(path("GET /old"), Some(("/old".into(), None)));
    assert_eq!(path("GET example.com/x HTTP/1.1"), None);
}

#[test]
fn the_common_log_format_without_referrer_and_agent_reads() {
    let line = r#"192.0.2.12 - - [11/Dec/2026:10:04:30 +0000] "HEAD / HTTP/1.0" 200 0"#;
    let entry = entry(AccessFormat::NginxCombined, line);
    assert_eq!(entry.status, 200);
    assert_eq!(entry.user_agent, None);
}

#[test]
fn the_timed_fields_read_and_upstream_times_are_summed() {
    let entries: Vec<AccessEntry> = parsed(AccessFormat::NginxTimed, TIMED)
        .into_iter()
        .map(|result| result.expect("every timed line reads"))
        .collect();
    assert_eq!(entries.len(), 5);
    assert!(entries.iter().all(|e| e.format == AccessFormat::NginxTimed));
    assert!(entries
        .iter()
        .all(|e| e.host.as_deref() == Some("shop.example.com")));
    let request: Vec<Option<f64>> = entries.iter().map(|e| e.request_time_ms).collect();
    assert_eq!(
        request,
        [
            Some(4.0),
            Some(120.0),
            Some(0.0),
            Some(60_001.0),
            Some(80.0)
        ]
    );
    let upstream = entries[1].upstream_time_ms.expect("three upstream times");
    assert!((upstream - 115.0).abs() < 1e-9, "{upstream}");
    assert_eq!(entries[2].upstream_time_ms, None);
}

#[test]
fn the_offered_log_format_makes_lines_the_timed_parser_reads() {
    // The variables of the offered line, filled in by hand in order.
    assert!(NGINX_TIMED_LOG_FORMAT.starts_with("log_format senvakara '"));
    assert!(NGINX_TIMED_LOG_FORMAT.contains(
        "\"$http_user_agent\" rt=$request_time urt=\"$upstream_response_time\" host=\"$host\"';"
    ));
    let filled = NGINX_TIMED_LOG_FORMAT
        .trim_start_matches("log_format senvakara '")
        .trim_end_matches("';")
        .replace("$remote_addr", "192.0.2.1")
        .replace("$remote_user", "-")
        .replace("$time_local", "11/Dec/2026:10:00:00 +0000")
        .replace("$request_time", "0.250")
        .replace("$request", "GET / HTTP/1.1")
        .replace("$status", "200")
        .replace("$body_bytes_sent", "5")
        .replace("$http_referer", "-")
        .replace("$http_user_agent", "curl/8.5.0")
        .replace("$upstream_response_time", "0.200")
        .replace("$host", "example.com");
    let entry = entry(AccessFormat::Unknown, &filled);
    assert_eq!(entry.format, AccessFormat::NginxTimed);
    assert_eq!(entry.request_time_ms, Some(250.0));
    assert_eq!(entry.host.as_deref(), Some("example.com"));
}

#[test]
fn nginx_json_lines_read_with_our_field_names() {
    let results = parsed(AccessFormat::NginxJson, NGINX_JSON);
    assert_eq!(results.len(), 5);
    let first = results[0].clone().expect("the first line reads");
    assert_eq!(first.format, AccessFormat::NginxJson);
    assert_eq!(first.time, at(1, 0));
    assert_eq!(first.request.map(|r| r.path), Some("/users/42".into()));
    assert_eq!(
        first.user_agent.as_deref(),
        Some(r#"Mozilla/5.0 "quoted" agent"#)
    );
    assert_eq!(first.referrer, None);
    assert_eq!(first.request_time_ms, Some(12.0));
    let second = results[1].clone().expect("the IPv6 line reads");
    assert_eq!(
        (second.client.as_str(), second.status),
        ("2001:db8::7", 101)
    );
    assert_eq!(second.time, at(30, 0));
    let garbage = results[2].clone().expect("the garbage request still reads");
    assert_eq!((garbage.request, garbage.host), (None, None));
    let closed = results[3].clone().expect("the 499 line reads");
    assert_eq!(closed.status, 499);
    assert_eq!(
        closed.referrer.as_deref(),
        Some("https://shop.example.com/")
    );
    assert_eq!(closed.upstream_time_ms, None);
    assert_eq!(
        results[4],
        Err(AccessLineError::Unreadable(AccessFormat::NginxJson))
    );
}

#[test]
fn caddy_lines_read_and_other_loggers_are_skipped() {
    let all: Vec<Result<AccessEntry, AccessLineError>> = lines(CADDY)
        .into_iter()
        .map(|line| parse_line(AccessFormat::CaddyJson, line))
        .collect();
    assert_eq!(all[2], Err(AccessLineError::NotAccess));
    let first = all[0].clone().expect("the documented entry reads");
    assert_eq!(first.format, AccessFormat::CaddyJson);
    assert_eq!(
        first.time.unix_nanos() / 1_000_000,
        (TEN_OCLOCK + 1) * 1000 + 524
    );
    assert_eq!(first.client, "192.0.2.10");
    let request = first.request.expect("a request");
    assert_eq!(
        (
            request.method.as_str(),
            request.path.as_str(),
            request.has_query
        ),
        ("GET", "/users/7", true)
    );
    assert_eq!(request.protocol.as_deref(), Some("HTTP/2.0"));
    assert_eq!(first.referrer.as_deref(), Some("https://shop.example.com/"));
    assert_eq!(first.bytes_sent, Some(10_900));
    let duration = first.request_time_ms.expect("a duration");
    assert!((duration - 0.929_675).abs() < 1e-9, "{duration}");
    let second = all[1].clone().expect("the RFC 3339 entry reads");
    assert_eq!(second.time, at(10, 250));
    assert_eq!(
        second.client, "2001:db8::7",
        "an empty client_ip falls back"
    );
    assert_eq!((second.status, second.request_time_ms), (101, Some(1500.0)));
    let failed = all[3].clone().expect("the 502 entry reads");
    assert_eq!((failed.status, failed.user_agent), (502, None));
    let garbage = all[4].clone().expect("the garbage entry reads");
    assert_eq!(garbage.request, None);
}

#[test]
fn hostile_lines_never_panic_and_are_unreadable() {
    let long = vec![b'a'; 200_000];
    let quote_run = vec![b'"'; 10_000];
    let mut cut_escape =
        br#"1.2.3.4 - - [11/Dec/2026:10:00:00 +0000] "GET / HTTP/1.1" 200 1 "-" "\x"#.to_vec();
    cut_escape.extend_from_slice(b"\xff\xfe");
    for line in [
        &b"\x00\x01\x02\xff\xfe"[..],
        b"{",
        b"{\"request\":{}}",
        b"[1,2,3]",
        b"1.2.3.4 - - [",
        b"1.2.3.4 - - [11/Dec/2026:10:00:00 +0000] \"GET / HTTP/1.1\" 2000 1",
        b"1.2.3.4 - - [99/Dec/2026:10:00:00 +0000] \"GET / HTTP/1.1\" 200 1",
        b"1.2.3.4 - - [11/Dec/2026:10:00:00 +0000] \"GET / HTTP/1.1",
        &long,
        &quote_run,
        &cut_escape,
    ] {
        for format in [
            AccessFormat::Unknown,
            AccessFormat::NginxCombined,
            AccessFormat::CaddyJson,
        ] {
            assert!(
                matches!(
                    parse_line(format, line),
                    Err(AccessLineError::Unreadable(_))
                ),
                "{:?}",
                String::from_utf8_lossy(&line[..line.len().min(40)])
            );
        }
    }
}

#[test]
fn caps_keep_fields_short_and_whole_characters() {
    let agent = "é".repeat(MAX_USER_AGENT_BYTES);
    let path = format!("/{}", "x".repeat(MAX_PATH_BYTES * 2));
    let line = format!(
        r#"1.2.3.4 - - [11/Dec/2026:10:00:00 +0000] "GET {path} HTTP/1.1" 200 1 "-" "{agent}""#
    );
    let entry = entry(AccessFormat::NginxCombined, &line);
    let kept = entry.user_agent.expect("an agent");
    assert!(kept.len() <= MAX_USER_AGENT_BYTES && kept.chars().all(|c| c == 'é'));
    assert_eq!(entry.request.map(|r| r.path.len()), Some(MAX_PATH_BYTES));
}

#[test]
fn the_format_is_detected_from_the_first_lines() {
    assert_eq!(detect_format(lines(COMBINED)), AccessFormat::NginxCombined);
    assert_eq!(detect_format(lines(TIMED)), AccessFormat::NginxTimed);
    assert_eq!(detect_format(lines(NGINX_JSON)), AccessFormat::NginxJson);
    assert_eq!(detect_format(lines(CADDY)), AccessFormat::CaddyJson);
    let error_log: &[u8] = include_bytes!("../../tests/fixtures/logs/nginx-error.txt");
    assert_eq!(detect_format(lines(error_log)), AccessFormat::Unknown);
    assert_eq!(detect_format(Vec::<&[u8]>::new()), AccessFormat::Unknown);
}

#[test]
fn the_format_says_whether_it_logs_response_times() {
    assert!(!AccessFormat::NginxCombined.logs_response_time());
    assert!(!AccessFormat::Unknown.logs_response_time());
    assert!(AccessFormat::NginxTimed.logs_response_time());
    assert!(AccessFormat::CaddyJson.logs_response_time());
}

#[test]
fn paths_fold_ids_and_keep_slugs() {
    let cases = [
        ("/users/123", "/users/:id"),
        ("/users/456/posts/7", "/users/:id/posts/:id"),
        ("/u/550e8400-e29b-41d4-a716-446655440000", "/u/:id"),
        ("/blob/9f8e7d6c5b4a3928", "/blob/:id"),
        ("/t/V1StGXR8Z5jdHi6BmyTq", "/t/:id"),
        ("/export/123.json", "/export/:id.json"),
        ("/blog/my-first-post-2024", "/blog/my-first-post-2024"),
        ("/assets/app.css", "/assets/app.css"),
        ("/", "/"),
        ("", ""),
    ];
    for (path, key) in cases {
        assert_eq!(normalize_path(path), key, "{path}");
    }
    assert!(normalize_path(&"/a".repeat(1000)).len() <= 256);
}

#[test]
fn user_agents_fall_into_coarse_classes() {
    let class = |agent: Option<&str>| AgentClass::of(agent);
    assert_eq!(
        class(Some("Mozilla/5.0 (X11) Firefox/133.0")),
        AgentClass::Browser
    );
    assert_eq!(
        class(Some("Mozilla/5.0 (compatible; Googlebot/2.1)")),
        AgentClass::Bot
    );
    assert_eq!(class(Some("curl/8.5.0")), AgentClass::Tool);
    assert_eq!(class(Some("Go-http-client/1.1")), AgentClass::Tool);
    assert_eq!(class(Some("zgrab/0.x")), AgentClass::Other);
    assert_eq!(class(None), AgentClass::Missing);
}

#[test]
fn a_real_nginx_log_counts_what_was_counted_by_hand_on_the_host() {
    // The access log of host nginx on Ubuntu 24.04 (its default `combined`
    // format), captured on 2026-12-11 with addresses scrubbed. Counted on
    // the host with awk over 11:00 to 12:00 UTC: 27 requests, 5 answered
    // 200, 4 answered 400 (three TLS hellos and one junk line sent to the
    // plain port) and 18 answered 404.
    let log = include_bytes!("../../tests/fixtures/access/nginx-ubuntu-24.04.txt");
    let range = crate::logquery::TimeRange::new(at(3600, 0), at(7200, 0)).unwrap();
    let mut aggregate = AccessAggregate::new(range, 60).unwrap();
    let mut reader = AccessReader::new(AccessFormat::Unknown);
    for chunk in log.chunks(1000) {
        reader.push(chunk, &mut aggregate);
    }
    let earliest = reader.earliest();
    assert_eq!(reader.finish(&mut aggregate), AccessFormat::NginxCombined);
    assert_eq!(earliest, Some(at(-4574, 0)), "08:43:46, the first line");
    let report = aggregate.report(10);
    assert_eq!(report.requests, 27);
    assert_eq!(report.status_classes.success, 5);
    assert_eq!(report.status_classes.client_error, 22);
    assert_eq!(report.status_classes.server_error, 0);
    assert_eq!(report.status_codes, vec![(404, 18), (200, 5), (400, 4)]);
    assert_eq!(report.malformed_requests, 4);
    assert_eq!(report.unreadable_lines, 0);
    assert_eq!(report.outside_range, 35);
    assert_eq!(report.response_time, None);
    assert!(matches!(
        report.response_time_hint,
        Some(ResponseTimeHint::NginxLogFormat { .. })
    ));
}
