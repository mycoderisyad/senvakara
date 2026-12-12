//! The throttle of `hub.issue.new` notices, through `Hub::ingest`.

use serde_json::json;

use crate::hub::errors::tests::{event, project};
use crate::hub::testing::{hub, TestHub};

fn raise(test: &TestHub, project_id: &str, name: &str) {
    let raised = json!({"exception": {"values": [{"type": name, "value": "x"}]}});
    let mut accepted = event("x", raised);
    accepted.project_id = project_id.into();
    test.hub.ingest(accepted);
    test.clock.advance(1_000);
}

#[test]
fn a_burst_of_new_issues_sends_ten_notices_then_one_summary() {
    let test = hub();
    project(&test);
    project(&test);
    for n in 0..50 {
        raise(&test, "1", &format!("E{n}"));
    }
    raise(&test, "2", "Other");
    let kinds = test.events.kinds();
    let mut expected = vec!["hub.issue.new"; 10];
    expected.extend(["hub.issue.throttled", "hub.issue.new"]);
    assert_eq!(kinds, expected, "the other project is not held back");
    let throttled = test.events.0.lock().unwrap()[10].2.clone();
    assert_eq!(throttled["project_id"], 1);
    assert_eq!(throttled["notices"], 10);

    test.clock.advance(10 * 60_000);
    raise(&test, "1", "Later");
    let events = test.events.0.lock().unwrap();
    let (_, kind, body) = events.last().unwrap();
    assert_eq!(kind, "hub.issue.new");
    assert_eq!(body["title"], "Later: x");
    assert_eq!(body["suppressed"], 40, "the issues not announced");
    assert!(events[..10]
        .iter()
        .all(|(_, _, body)| body.get("suppressed").is_none()));
}
