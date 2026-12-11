//! MON-IMPL-48 pass line for grouping and issue states: the same error twice
//! is one issue with count 2, a different error is a second issue, and a
//! resolved issue that recurs reopens and alerts.

use std::collections::HashMap;
use std::path::PathBuf;

use senvakara_monitor_core::envelope::{normalize_event, parse_envelope, Event, Limits};
use senvakara_monitor_core::grouping::{group, Action, Basis, Issue, IssueState, Notice};
use senvakara_monitor_core::scrub::scrub_event;
use serde_json::json;

/// The scrubbed event of a recorded envelope.
fn fixture_event(name: &str) -> Event {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/test-fixtures/sentry-envelopes")
        .join(format!("{name}.envelope"));
    // LF in the repository; a Windows checkout may have made it CRLF.
    let text = String::from_utf8(std::fs::read(path).unwrap())
        .unwrap()
        .replace("\r\n", "\n");
    let envelope = parse_envelope(text.as_bytes(), &Limits::default()).unwrap();
    let mut event = normalize_event(envelope.event.unwrap(), envelope.event_id.as_deref()).unwrap();
    scrub_event(&mut event);
    event
}

fn event(value: serde_json::Value) -> Event {
    normalize_event(value.to_string().as_bytes(), None).unwrap()
}

/// An in-memory stand-in for the issue store: hash to issue.
#[derive(Default)]
struct Store {
    issues: HashMap<String, Issue>,
}

impl Store {
    fn ingest(&mut self, event: &Event, received_ms: i64) -> Notice {
        let grouping = group(event);
        match self.issues.get_mut(&grouping.hash) {
            Some(issue) => issue.record(event, received_ms),
            None => {
                let (issue, notice) = Issue::open(&grouping, event, received_ms);
                self.issues.insert(grouping.hash, issue);
                notice
            }
        }
    }
}

const NAMES: [&str; 5] = [
    "go",
    "jvm-java-core",
    "laravel",
    "nextjs-browser",
    "nextjs-server",
];

#[test]
fn the_same_error_twice_is_one_issue_with_count_two() {
    let mut store = Store::default();
    let first = fixture_event("laravel");
    let mut again = first.clone();
    again.event_id = "0".repeat(32);
    again.timestamp_ms = Some(1);
    assert_eq!(store.ingest(&first, 1000), Notice::NewIssue);
    assert_eq!(store.ingest(&again, 2000), Notice::Quiet);
    assert_eq!(store.issues.len(), 1);
    let issue = store.issues.values().next().unwrap();
    assert_eq!(issue.count, 2);
    assert_eq!((issue.first_seen_ms, issue.last_seen_ms), (1000, 2000));
    assert_eq!(issue.environments, vec!["local".to_owned()]);
}

#[test]
fn each_recorded_sdk_error_is_its_own_issue() {
    let mut store = Store::default();
    for name in NAMES {
        assert_eq!(
            store.ingest(&fixture_event(name), 0),
            Notice::NewIssue,
            "{name}"
        );
    }
    assert_eq!(store.issues.len(), NAMES.len());
}

#[test]
fn recorded_errors_group_by_their_frames_with_readable_titles() {
    let go = group(&fixture_event("go"));
    assert_eq!(go.basis, Basis::Frames);
    assert_eq!(
        go.title,
        "runtime.plainError: assignment to entry in nil map"
    );
    assert_eq!(go.culprit, "boom (main)");
    assert_eq!(go.hash.len(), 32);
    // Java sends no in_app at all, so every frame counts.
    assert_eq!(group(&fixture_event("jvm-java-core")).basis, Basis::Frames);
    let laravel = group(&fixture_event("laravel"));
    assert_eq!(
        laravel.culprit,
        "Illuminate\\Routing\\RouteFileRegistrar::{closure} (web.php)"
    );
}

fn trace(value: &str, function: &str, line: u32) -> serde_json::Value {
    json!({"exception": {"values": [{"type": "TypeError", "value": value,
    "stacktrace": {"frames": [
        {"function": "vendor", "filename": "/vendor/lib.js", "lineno": 1, "in_app": false},
        {"function": function, "abs_path": "/srv/app/src/Pay.js", "lineno": line, "in_app": true}
    ]}}]}})
}

#[test]
fn moved_lines_and_new_values_stay_one_issue_but_another_function_does_not() {
    let base = group(&event(trace("x is undefined", "pay", 10)));
    let moved = group(&event(trace("y is undefined", "pay", 99)));
    let other = group(&event(trace("x is undefined", "refund", 10)));
    assert_eq!(base.hash, moved.hash);
    assert_ne!(base.hash, other.hash);
    let windows = trace("x", "pay", 10)
        .to_string()
        .replace("/srv/app/src/Pay.js", "C:\\\\app\\\\pay.js");
    let windows = normalize_event(windows.as_bytes(), None).unwrap();
    assert_eq!(group(&windows).hash, base.hash);
}

#[test]
fn without_frames_the_exception_then_the_message_decides() {
    let a = group(&event(
        json!({"exception": [{"type": "E", "value": "order 41 failed"}]}),
    ));
    let b = group(&event(
        json!({"exception": [{"type": "E", "value": "order 42 failed"}]}),
    ));
    let c = group(&event(
        json!({"exception": [{"type": "E", "value": "payment failed"}]}),
    ));
    assert_eq!(a.basis, Basis::Exception);
    assert_eq!(a.hash, b.hash);
    assert_ne!(a.hash, c.hash);
    let m1 = group(&event(json!({"message": "disk 91% full on sda1"})));
    let m2 = group(&event(json!({"message": "disk 97% full on sda1"})));
    assert_eq!(m1.basis, Basis::Message);
    assert_eq!(m1.hash, m2.hash);
    assert_eq!(m1.title, "disk 91% full on sda1");
    let nothing = group(&event(json!({})));
    assert_eq!(
        (nothing.basis, nothing.title.as_str()),
        (Basis::Nothing, "<unlabeled event>")
    );
}

#[test]
fn a_fingerprint_overrides_and_default_stands_for_our_grouping() {
    let mut first = event(trace("x", "pay", 10));
    let ours = group(&first).hash;
    first.fingerprint = vec!["checkout".to_owned()];
    let custom = group(&first);
    assert_eq!(custom.basis, Basis::Fingerprint);
    let mut other_error = event(trace("x", "refund", 10));
    other_error.fingerprint = vec!["checkout".to_owned()];
    assert_eq!(group(&other_error).hash, custom.hash);
    first.fingerprint = vec!["{{ default }}".to_owned(), "eu".to_owned()];
    let split = group(&first).hash;
    first.fingerprint = vec!["{{default}}".to_owned(), "us".to_owned()];
    assert_ne!(group(&first).hash, split);
    assert_ne!(split, ours);
    assert_ne!(split, custom.hash);
}

#[test]
fn a_resolved_issue_that_recurs_reopens_and_alerts() {
    let mut store = Store::default();
    let error = fixture_event("go");
    store.ingest(&error, 0);
    let hash = group(&error).hash;
    store.issues.get_mut(&hash).unwrap().apply(Action::Resolve);
    let notice = store.ingest(&error, 10);
    assert_eq!(notice, Notice::Regression);
    assert!(notice.alerts());
    assert_eq!(store.issues[&hash].state, IssueState::Unresolved);
    store.issues.get_mut(&hash).unwrap().apply(Action::Ignore);
    assert_eq!(store.ingest(&error, 20), Notice::Quiet);
    assert_eq!(store.issues[&hash].state, IssueState::Ignored);
    assert_eq!(store.issues[&hash].count, 3);
}
