//! Projects, the issue store and its answers (MON-IMPL-48).

use senvakara_monitor_core::envelope::{normalize_event, Accepted, Answer};
use senvakara_monitor_core::grouping::IssueState;
use senvakara_monitor_core::protocol::{
    from_payload, DsnParts, End, EndStatus, ErrorCode, EventFull, HubRequest, IssueAction,
    IssueDetail, IssueQuery, IssueRow, IssueSort, IssueStateSet, IssuesChunk, IssuesQuery, KeyAdd,
    KeyRemove, Kind, ProjectCreate, ProjectDelete, ProjectList, SignalList, WriteAuth,
};
use senvakara_monitor_core::rules::Value;
use serde_json::json;

use super::{fit, ISSUE_NEW, ISSUE_REGRESSION, MAX_STORED_EVENT};
use crate::hub::answer::tests::{ask, refused, reply};
use crate::hub::checks::Net;
use crate::hub::testing::{auth, hub, hub_with, TestHub};
use crate::hub::HubConfig;

fn project(test: &TestHub) -> DsnParts {
    let create = HubRequest::ProjectsCreate(ProjectCreate {
        auth: auth(),
        name: "Shop".into(),
    });
    reply(&test.hub, create)
}

fn event(message: &str, extra: serde_json::Value) -> Accepted {
    let mut body = json!({
        "event_id": "0123456789abcdef0123456789abcdef",
        "platform": "python",
        "level": "error",
        "exception": {"values": [{"type": "KeyError", "value": message, "stacktrace": {
            "frames": [{"filename": "shop/cart.py", "function": "add", "lineno": 10,
                        "in_app": true}]
        }}]},
        "user": {"id": "42", "ip_address": "198.51.100.7"},
        "request": {"url": "https://shop.example/cart?token=abc",
                    "headers": {"Authorization": "Bearer secret-value-123"}}
    });
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        body.extend(extra.clone());
    }
    let bytes = serde_json::to_vec(&body).unwrap();
    Accepted {
        project_id: "1".into(),
        public_key: "k".into(),
        event: Some(normalize_event(&bytes, None).unwrap()),
        dropped: 0,
        unknown: 0,
        answer: Answer {
            status: 200,
            headers: Vec::new(),
            body: String::new(),
        },
    }
}

fn issues(test: &TestHub, state: Option<IssueState>, sort: IssueSort) -> Vec<IssueRow> {
    let query = IssuesQuery {
        project_id: 1,
        state,
        sort,
        limit: 1_000,
    };
    let frames = ask(&test.hub, HubRequest::IssuesList(query));
    let (last, chunks) = frames.split_last().unwrap();
    assert_eq!(
        End::decode(&last.payload).unwrap().status,
        EndStatus::Complete
    );
    chunks
        .iter()
        .flat_map(|frame| {
            assert_eq!(frame.kind, Kind::Chunk);
            from_payload::<IssuesChunk>(&frame.payload).unwrap().issues
        })
        .collect()
}

fn set_state(test: &TestHub, issue_id: i64, action: IssueAction) -> IssueRow {
    let set = HubRequest::IssuesSetState(IssueStateSet {
        auth: auth(),
        issue_id,
        action,
    });
    reply(&test.hub, set)
}

#[test]
fn a_project_is_created_with_a_key_and_the_dsn_parts() {
    let test = hub();
    let parts = project(&test);
    assert_eq!(parts.project_id, 1);
    assert_eq!(parts.envelope_path, "/api/1/envelope/");
    assert_eq!(parts.public_key.len(), 32);
    assert!(parts.public_key.bytes().all(|b| b.is_ascii_hexdigit()));
    let added: DsnParts = reply(
        &test.hub,
        HubRequest::ProjectsKeyAdd(KeyAdd {
            auth: auth(),
            project_id: 1,
        }),
    );
    assert_ne!(added.public_key, parts.public_key);
    let keys = test.hub.project_keys();
    assert_eq!(keys.len(), 2);
    assert!(keys.iter().all(|key| key.project_id == "1"));
    let remove = HubRequest::ProjectsKeyRemove(KeyRemove {
        auth: auth(),
        project_id: 1,
        public_key: parts.public_key,
    });
    let list: ProjectList = reply(&test.hub, remove);
    assert_eq!(list.projects[0].public_keys, [added.public_key]);
}

#[test]
fn project_writes_need_the_secret_and_names_are_plain_text() {
    let test = hub();
    let stranger = WriteAuth {
        secret: "ab".repeat(32),
    };
    let create = |auth, name: &str| {
        HubRequest::ProjectsCreate(ProjectCreate {
            auth,
            name: name.into(),
        })
    };
    assert_eq!(
        refused(&test.hub, create(stranger, "Shop")),
        ErrorCode::Unauthorized
    );
    assert_eq!(refused(&test.hub, create(auth(), "")), ErrorCode::BadParams);
    assert_eq!(
        refused(&test.hub, create(auth(), "a\u{7}b")),
        ErrorCode::BadParams
    );
    let list: ProjectList = reply(&test.hub, HubRequest::ProjectsList);
    assert!(list.projects.is_empty());
}

#[test]
fn events_are_scrubbed_before_they_are_grouped_and_stored() {
    let test = hub();
    project(&test);
    test.hub.ingest(event("'sku-1'", json!({})));
    let rows = issues(&test, None, IssueSort::LastSeen);
    let detail: IssueDetail = reply(
        &test.hub,
        HubRequest::IssuesGet(IssueQuery {
            issue_id: rows[0].id,
            events: 10,
        }),
    );
    assert_eq!(detail.events.len(), 1);
    assert!(detail.events[0].first);
    let full: EventFull = reply(
        &test.hub,
        HubRequest::EventsGet(senvakara_monitor_core::protocol::EventQuery {
            id: detail.events[0].id,
        }),
    );
    let stored = serde_json::to_string(&full.event).unwrap();
    assert!(!stored.contains("198.51.100.7"), "{stored}");
    assert!(!stored.contains("secret-value-123"), "{stored}");
    assert_eq!(full.event.user.as_ref().unwrap().id.as_deref(), Some("42"));
}

#[test]
fn the_same_error_counts_on_one_issue_and_a_resolved_one_regresses() {
    let test = hub();
    project(&test);
    test.hub.ingest(event("'sku-1'", json!({})));
    test.hub.ingest(event("'sku-2'", json!({})));
    test.hub.ingest(event(
        "other",
        json!({"exception": {"values": [{"type": "ValueError",
        "value": "bad"}]}}),
    ));
    assert_eq!(test.events.kinds(), [ISSUE_NEW, ISSUE_NEW]);
    let rows = issues(&test, None, IssueSort::Count);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].issue.count, 2, "most events first");
    let key_error = rows[0].id;
    let resolved = set_state(&test, key_error, IssueAction::Resolve);
    assert_eq!(resolved.issue.state, IssueState::Resolved);
    assert_eq!(
        issues(&test, Some(IssueState::Resolved), IssueSort::LastSeen).len(),
        1
    );
    test.hub.ingest(event("'sku-3'", json!({})));
    assert_eq!(
        test.events.kinds().last().map(String::as_str),
        Some(ISSUE_REGRESSION)
    );
    let signals: SignalList = reply(&test.hub, HubRequest::Signals);
    let value = |name: &str| {
        signals
            .signals
            .iter()
            .find(|signal| signal.subject == "1" && signal.signal == name)
            .map(|signal| signal.value.clone())
    };
    assert_eq!(value("errors.events_5m"), Some(Value::Number(4.0)));
    assert_eq!(
        value("errors.newest_issue"),
        Some(Value::Text(rows[1].id.max(rows[0].id).to_string()))
    );
    assert_eq!(
        value("errors.newest_regression"),
        Some(Value::Text(format!("{key_error}:3")))
    );
    let ignored = set_state(&test, key_error, IssueAction::Ignore);
    assert_eq!(ignored.issue.state, IssueState::Ignored);
    let set = HubRequest::IssuesSetState(IssueStateSet {
        auth: WriteAuth {
            secret: "cd".repeat(32),
        },
        issue_id: key_error,
        action: IssueAction::Reopen,
    });
    assert_eq!(refused(&test.hub, set), ErrorCode::Unauthorized);
}

#[test]
fn an_issue_keeps_its_newest_thirty_events_and_its_first() {
    let test = hub();
    project(&test);
    for n in 0..40 {
        test.hub.ingest(event(&format!("'sku-{n}'"), json!({})));
        test.clock.advance(1_000);
    }
    let rows = issues(&test, None, IssueSort::LastSeen);
    assert_eq!(rows[0].issue.count, 40);
    let detail: IssueDetail = reply(
        &test.hub,
        HubRequest::IssuesGet(IssueQuery {
            issue_id: rows[0].id,
            events: 31,
        }),
    );
    assert_eq!(detail.events.len(), 31);
    assert!(
        detail.events.last().unwrap().first,
        "the first event is kept"
    );
    let store = test.hub.store.lock().unwrap();
    assert_eq!(store.event_count().unwrap(), 31);
}

#[test]
fn a_project_over_its_quota_loses_its_oldest_events_but_no_issue() {
    let config = HubConfig {
        project_quota_bytes: 40 * 1024,
        ..HubConfig::default()
    };
    let test = hub_with(Net::public(), config);
    project(&test);
    let padding = "p".repeat(2_000);
    for n in 0..60 {
        let tags = json!({"extra": {"note": padding.clone()},
            "exception": {"values": [{"type": format!("E{n}"), "value": "x"}]}});
        test.hub.ingest(event("x", tags));
    }
    let rows = issues(&test, None, IssueSort::LastSeen);
    assert_eq!(rows.len(), 60, "issue rows are never pruned");
    let store = test.hub.store.lock().unwrap();
    let used: i64 = store
        .conn
        .query_row("SELECT SUM(size) FROM events", [], |row| row.get(0))
        .unwrap();
    assert!(used <= 40 * 1024, "{used}");
}

#[test]
fn deleting_a_project_removes_its_keys_issues_and_events() {
    let test = hub();
    project(&test);
    test.hub.ingest(event("'sku-1'", json!({})));
    let delete = HubRequest::ProjectsDelete(ProjectDelete {
        auth: auth(),
        project_id: 1,
    });
    let list: ProjectList = reply(&test.hub, delete);
    assert!(list.projects.is_empty());
    assert!(test.hub.project_keys().is_empty());
    let store = test.hub.store.lock().unwrap();
    assert_eq!(store.event_count().unwrap(), 0);
}

#[test]
fn an_event_too_large_to_store_loses_optional_parts_first() {
    let mut event = event("'sku-1'", json!({})).event.unwrap();
    let blob = serde_json::Value::String("b".repeat(300 * 1024));
    event.extra.insert("blob".to_owned(), blob);
    let (body, trimmed) = fit(&mut event);
    assert!(body.len() <= MAX_STORED_EVENT, "{}", body.len());
    assert!(trimmed.contains(&"extra".to_owned()));
    assert_eq!(event.exceptions.len(), 1, "the exception stays");
}
