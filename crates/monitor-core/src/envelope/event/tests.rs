use serde_json::json;

use super::*;

fn event(value: serde_json::Value) -> Event {
    normalize_event(value.to_string().as_bytes(), None).unwrap()
}

#[test]
fn a_bare_exception_array_reads_like_the_values_form() {
    let frames = json!({"frames": [{"function": "boom", "lineno": 14, "in_app": true}]});
    let go = event(json!({"exception": [{"type": "E", "value": "v", "stacktrace": frames}]}));
    let js = event(json!({"exception": {"values": [{"type": "E", "value": "v",
        "stacktrace": frames}]}}));
    assert_eq!(go.exceptions, js.exceptions);
    assert_eq!(go.exceptions[0].frames[0].lineno, Some(14));
}

#[test]
fn the_header_id_is_used_when_the_body_has_none() {
    let payload = br#"{"level":"error"}"#;
    let from_header =
        normalize_event(payload, Some("FEDCBA98-7654-3210-FEDC-BA9876543210")).unwrap();
    assert_eq!(from_header.event_id, "fedcba9876543210fedcba9876543210");
    let derived = normalize_event(payload, None).unwrap();
    assert_eq!(derived.event_id.len(), 32);
    assert_eq!(derived, normalize_event(payload, None).unwrap());
}

#[test]
fn logentry_wins_over_message_and_keeps_its_template() {
    let with_params = event(json!({
        "logentry": {"message": "user %s failed", "formatted": "user 42 failed"},
        "message": "ignored"
    }));
    assert_eq!(
        with_params.message,
        Some(Message {
            formatted: "user 42 failed".to_owned(),
            template: Some("user %s failed".to_owned()),
        })
    );
    let plain = event(json!({"message": "hello"}));
    assert_eq!(plain.message.unwrap().formatted, "hello");
    let object = event(json!({"message": {"message": "m"}}));
    assert_eq!(object.message.unwrap().formatted, "m");
}

#[test]
fn headers_and_tags_come_from_objects_lists_and_pairs() {
    let e = event(json!({
        "request": {"method": "GET", "headers": {"accept": ["*/*", "text/html"]},
            "query_string": [["a", "1"], ["b", "2"]], "cookies": "sid=secret"},
        "tags": [["turbopack", true], ["bad"], ["n", 3]]
    }));
    let request = e.request.unwrap();
    assert_eq!(
        request.headers,
        vec![("accept".to_owned(), "*/*, text/html".to_owned())]
    );
    assert_eq!(request.query_string.as_deref(), Some("a=1&b=2"));
    assert_eq!(
        e.tags,
        vec![
            ("turbopack".to_owned(), "true".to_owned()),
            ("n".to_owned(), "3".to_owned())
        ]
    );
}

#[test]
fn levels_default_to_error_and_unknown_fields_are_ignored() {
    let e = event(json!({"level": 5, "platform": "", "unknown": {"x": 1}}));
    assert_eq!(e.level, Level::Error);
    assert_eq!(e.platform, "other");
    assert_eq!(event(json!({"level": "warn"})).level, Level::Warning);
}

#[test]
fn long_strings_and_long_lists_are_cut() {
    let list: Vec<_> = (0..1000)
        .map(|n| json!({"function": format!("f{n}")}))
        .collect();
    let e = event(json!({
        "exception": {"values": [{"type": "T".repeat(100_000), "stacktrace": {"frames": list}}]},
        "breadcrumbs": (0..1000).map(|n| json!({"message": n.to_string()})).collect::<Vec<_>>(),
    }));
    let exception = &e.exceptions[0];
    assert_eq!(exception.ty.as_ref().unwrap().len(), frames::MAX_TYPE);
    assert_eq!(exception.frames.len(), frames::MAX_FRAMES);
    assert_eq!(
        exception.frames.last().unwrap().function.as_deref(),
        Some("f999")
    );
    assert_eq!(e.breadcrumbs.len(), parts::MAX_BREADCRUMBS);
    assert_eq!(e.breadcrumbs[0].message.as_deref(), Some("900"));
}

#[test]
fn payloads_that_are_not_json_objects_are_refused() {
    let deep = "[".repeat(100_000);
    for payload in [
        &b"[]"[..],
        b"\"x\"",
        b"{",
        b"{\"a\":\"\xff\"}",
        deep.as_bytes(),
    ] {
        assert_eq!(normalize_event(payload, None), Err(EventError::NotAnObject));
    }
}
