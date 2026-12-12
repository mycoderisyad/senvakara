use senvakara_app::monitoring::error_event::{Mechanism, Message, Sdk, User};
use senvakara_app::monitoring::Issue;
use slint::Model;

use super::*;

const T0: i64 = 1_800_000_000_000;

fn utc(_: i64) -> i64 {
    0
}

fn issue(state: IssueState, count: u64) -> IssueRow {
    IssueRow {
        id: 17,
        project_id: 4,
        issue: Issue {
            hash: "0".repeat(32),
            title: "TypeError: x is undefined".into(),
            culprit: "handler in src/app.ts".into(),
            state,
            count,
            first_seen_ms: T0,
            last_seen_ms: T0 + 60_000,
            level: Level::Error,
            releases: vec!["1.4.2".into()],
            environments: vec!["production".into()],
        },
    }
}

fn frame(function: &str, file: &str, line: u32) -> Frame {
    Frame {
        filename: Some(file.into()),
        abs_path: None,
        module: None,
        function: Some(function.into()),
        lineno: Some(line),
        colno: Some(5),
        in_app: Some(true),
        context_line: Some("  throw new TypeError(message);".into()),
        pre_context: Vec::new(),
        post_context: Vec::new(),
        vars: None,
        original: None,
    }
}

fn event() -> Event {
    let json = serde_json::json!({
        "event_id": "a".repeat(32),
        "platform": "javascript",
    });
    serde_json::from_value(event_json(json)).expect("an event of the hub")
}

/// An event as the hub stores one, with every list empty.
fn event_json(mut json: serde_json::Value) -> serde_json::Value {
    let defaults = serde_json::json!({
        "timestamp_ms": null,
        "level": "error",
        "logger": null,
        "transaction": null,
        "server_name": null,
        "release": null,
        "dist": null,
        "environment": null,
        "message": null,
        "exceptions": [],
        "stacktrace": [],
        "breadcrumbs": [],
        "request": null,
        "user": null,
        "tags": [],
        "contexts": {},
        "extra": {},
        "fingerprint": [],
        "sdk": null,
    });
    for (key, value) in defaults.as_object().expect("an object") {
        json.as_object_mut()
            .expect("an object")
            .entry(key.clone())
            .or_insert(value.clone());
    }
    json
}

fn view(event: Event) -> EventView {
    EventView {
        id: 9,
        issue_id: 17,
        project_id: 4,
        received_ms: T0,
        trimmed: Vec::new(),
        cut: false,
        event,
    }
}

#[test]
fn the_number_of_events_is_grouped_by_thousands() {
    assert_eq!(events_text(1), "1 event");
    assert_eq!(events_text(999), "999 events");
    assert_eq!(events_text(1_204), "1,204 events");
    assert_eq!(events_text(12_345_678), "12,345,678 events");
}

#[test]
fn an_issue_of_the_list_has_its_state_in_words_and_its_times() {
    let row = issue_row(&issue(IssueState::Unresolved, 1_204), &utc);
    assert_eq!(row.id.as_str(), "17");
    assert_eq!(
        (row.tone.as_str(), row.state.as_str()),
        ("attention", "Unresolved")
    );
    assert_eq!(row.level.as_str(), "Error");
    assert_eq!(row.count.as_str(), "1,204 events");
    assert_eq!(
        row.seen.as_str(),
        "Last Jan 15 08:01:00  ·  first Jan 15 08:00:00"
    );
    assert_eq!(state_word(IssueState::Resolved), ("live", "Resolved"));
    assert_eq!(state_word(IssueState::Ignored), ("idle", "Ignored"));
}

#[test]
fn a_title_an_application_sent_is_plain_text_of_one_line() {
    let mut row = issue(IssueState::Unresolved, 1);
    row.issue.title = "Error\u{1b}[31m: https://evil.example\nclick".into();
    let shown = issue_row(&row, &utc);
    assert_eq!(
        shown.title.as_str(),
        "Error [31m: https://evil.example click"
    );
    row.issue.title = "x".repeat(1000);
    assert_eq!(issue_row(&row, &utc).title.chars().count(), 240);
    row.issue.title = "  ".into();
    assert_eq!(
        issue_row(&row, &utc).title.as_str(),
        "An error without a title"
    );
}

#[test]
fn the_note_under_the_list_says_which_issues_it_shows() {
    let page = |issues: usize, offset: u32, capped: bool| IssuePage {
        issues: vec![issue(IssueState::Unresolved, 1); issues],
        offset,
        more: false,
        capped,
    };
    assert_eq!(page_note(&page(50, 50, false), true), "Issues 51 to 100.");
    assert!(page_note(&page(0, 0, false), false).starts_with("No issue yet."));
    assert_eq!(page_note(&page(0, 0, false), true), "No issue matches.");
    assert_eq!(page_note(&page(0, 50, false), true), "No more issues.");
    assert!(page_note(&page(50, 150, true), true).contains("narrow it"));
}

#[test]
fn the_facts_of_an_issue_name_its_releases_and_environments() {
    let facts = issue_facts(&issue(IssueState::Unresolved, 2), &utc);
    assert_eq!(
        facts,
        [
            "2 events at level error, first Jan 15 08:00:00, last Jan 15 08:01:00.",
            "Seen in release 1.4.2.",
            "Seen in environment production.",
        ]
    );
    let mut bare = issue(IssueState::Unresolved, 1);
    bare.issue.releases.clear();
    bare.issue.environments.clear();
    assert_eq!(issue_facts(&bare, &utc).len(), 1);
}

#[test]
fn an_event_of_the_issue_says_when_it_came_and_how_big_it_is() {
    let summary = EventSummary {
        id: 9,
        event_id: "a".repeat(32),
        received_ms: T0,
        level: Level::Warning,
        release: Some("1.4.2".into()),
        environment: None,
        size: 2048,
        first: true,
    };
    let row = event_row(&summary, true, &utc);
    assert_eq!(
        row.text.as_str(),
        "Jan 15 08:00:00  ·  Warning  ·  release 1.4.2  ·  2 KiB  ·  the first event"
    );
    assert!(row.current);
}

#[test]
fn a_frame_without_a_source_map_is_shown_as_it_was_sent() {
    let row = frame_row(&frame("handler", "chunk.js", 1));
    assert_eq!(row.place.as_str(), "handler in chunk.js:1:5");
    assert_eq!(row.raw.as_str(), "");
    assert_eq!(row.code.as_str(), "throw new TypeError(message);");
    assert!(row.own);

    let bare = Frame {
        filename: None,
        function: None,
        lineno: None,
        colno: None,
        in_app: None,
        context_line: None,
        ..frame("", "", 0)
    };
    let row = frame_row(&bare);
    assert_eq!(row.place.as_str(), "an unknown file");
    assert!(!row.own);
}

#[test]
fn a_symbolicated_frame_shows_the_original_place_and_names_the_minified_one() {
    let mut minified = frame("a", "chunk.js", 1);
    minified.colno = Some(20_481);
    minified.original = serde_json::from_value(serde_json::json!({
        "source": "src/orders/handler.ts",
        "lineno": 12,
        "colno": 5,
        "name": "placeOrder",
        "context_line": "    await charge(order);",
        "pre_context": [],
        "post_context": [],
        "in_app": true,
    }))
    .expect("an original frame");
    let row = frame_row(&minified);
    assert_eq!(
        row.place.as_str(),
        "placeOrder in src/orders/handler.ts:12:5"
    );
    assert_eq!(row.raw.as_str(), "Minified: chunk.js:1:20481");
    assert_eq!(row.code.as_str(), "await charge(order);");
    assert!(row.own);
}

#[test]
fn the_most_recent_call_is_the_first_frame_shown() {
    let frames = [frame("main", "main.go", 10), frame("handler", "app.go", 42)];
    let rows = frame_rows(&frames);
    assert_eq!(rows[0].place.as_str(), "handler in app.go:42:5");
    assert_eq!(rows[1].place.as_str(), "main in main.go:10:5");
    let deep = vec![frame("f", "f.go", 1); 150];
    assert_eq!(frame_rows(&deep).len(), 100);
}

#[test]
fn an_exception_has_its_type_its_value_and_how_it_was_caught() {
    let exception = Exception {
        ty: Some("TypeError".into()),
        value: Some("x is undefined".into()),
        module: Some("app.orders".into()),
        mechanism: Some(Mechanism {
            ty: Some("onunhandledrejection".into()),
            handled: Some(false),
        }),
        frames: vec![frame("handler", "app.ts", 12)],
    };
    let (title, detail, frames) = exception_row(&exception);
    assert_eq!(title, "TypeError: x is undefined");
    assert_eq!(
        detail,
        "Unhandled  ·  caught by onunhandledrejection  ·  module app.orders"
    );
    assert_eq!(frames.len(), 1);

    let bare = Exception {
        ty: None,
        value: None,
        module: None,
        mechanism: None,
        frames: Vec::new(),
    };
    assert_eq!(exception_row(&bare).0, "An exception without a type");

    let mut event = event();
    event.exceptions = vec![bare, exception];
    let views = exception_views(&event);
    assert_eq!(views[0].title.as_str(), "TypeError: x is undefined");
    assert_eq!(views[0].frames.row_count(), 1);
}

#[test]
fn the_head_and_the_message_of_an_event_are_cut_plain_text() {
    let mut event = event();
    event.server_name = Some("web-1".into());
    event.release = Some("1.4.2".into());
    event.sdk = Some(Sdk {
        name: "sentry.javascript.nextjs".into(),
        version: Some("9.1.0".into()),
    });
    event.message = Some(Message {
        formatted: "payment\nfailed".into(),
        template: None,
    });
    let view = view(event);
    assert_eq!(
        event_head(&view, &utc),
        "Received Jan 15 08:00:00  ·  javascript  ·  server web-1  ·  release 1.4.2  ·  sent \
         by sentry.javascript.nextjs 9.1.0"
    );
    assert_eq!(event_message(&view.event), "payment failed");
}

#[test]
fn breadcrumbs_tags_the_user_and_the_request_are_pairs_of_text() {
    let mut event = event();
    event.breadcrumbs = serde_json::from_value(serde_json::json!([
        {"timestamp_ms": T0, "type": null, "category": "navigation", "level": null,
         "message": "to /cart", "data": null},
        {"timestamp_ms": T0 + 1000, "type": "http", "category": null, "level": "warning",
         "message": null, "data": {"status": 503}},
    ]))
    .expect("breadcrumbs");
    let crumbs = crumb_rows(&event, &utc);
    assert_eq!(crumbs[0].key.as_str(), "Jan 15 08:00:01  http  warning");
    assert_eq!(crumbs[0].value.as_str(), "{\"status\":503}");
    assert_eq!(crumbs[1].value.as_str(), "to /cart");

    event.tags = vec![("browser".into(), "Firefox 140".into())];
    event.user = Some(User {
        id: Some("42".into()),
        username: None,
        email: None,
        ip_address: None,
        data: None,
    });
    let tags = tag_rows(&event);
    assert_eq!(tags[0].key.as_str(), "browser");
    assert_eq!(
        (tags[1].key.as_str(), tags[1].value.as_str()),
        ("user id", "42")
    );

    let request: RequestInfo = serde_json::from_value(serde_json::json!({
        "method": "POST",
        "url": "https://shop.example/cart\u{7}",
        "query_string": "",
        "headers": [["User-Agent", "curl/8"]],
        "env": [],
        "data": null,
    }))
    .expect("a request");
    let rows = request_rows(Some(&request));
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].value.as_str(), "https://shop.example/cart");
    assert!(request_rows(None).is_empty());
}

#[test]
fn what_was_left_out_of_an_event_is_said() {
    let mut event = event();
    event.stacktrace = vec![frame("f", "f.go", 1); 120];
    let mut view = view(event);
    assert_eq!(
        event_notes(&view),
        ["A stack trace has 120 frames; the 100 most recent are shown."]
    );
    view.trimmed = vec!["breadcrumbs".into(), "extra".into()];
    view.cut = true;
    let notes = event_notes(&view);
    assert_eq!(
        notes[0],
        "The hub cut this event to fit its size cap: breadcrumbs, extra."
    );
    assert_eq!(notes.len(), 3);
}

#[test]
fn a_project_is_named_with_its_app() {
    let project = ProjectView {
        id: 4,
        name: "checkout".into(),
        created_ms: T0,
        public_keys: Vec::new(),
        dsns: Vec::new(),
        component_id: None,
        app_id: None,
    };
    assert_eq!(project_label(&project, Some("Shop")), "checkout (Shop)");
    assert_eq!(project_label(&project, None), "checkout (no app)");
}
