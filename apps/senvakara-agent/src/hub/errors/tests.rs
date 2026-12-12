//! Projects, the issue store and its answers (MON-IMPL-48).

use senvakara_monitor_core::envelope::{normalize_event, Accepted, Answer};
use senvakara_monitor_core::grouping::{IssueState, MAX_RELEASES};
use senvakara_monitor_core::protocol::{
    from_payload, DsnParts, End, EndStatus, ErrorCode, EventFull, HubRequest, IssueAction,
    IssueDetail, IssueQuery, IssueRow, IssueSort, IssueStateSet, IssuesChunk, IssuesQuery, KeyAdd,
    KeyRemove, Kind, ProjectCreate, ProjectDelete, ProjectList, SignalList, SourceMapsList,
    SourceMapsQuery, WriteAuth, MAX_ISSUE_OFFSET, MAX_ISSUE_TEXT,
};
use senvakara_monitor_core::rules::Value;
use serde_json::json;

use super::{fit, ISSUE_NEW, ISSUE_REGRESSION, MAX_STORED_EVENT};
use crate::hub::answer::tests::{ask, refused, reply};
use crate::hub::checks::Net;
use crate::hub::testing::{auth, hub, hub_with, TestHub};
use crate::hub::HubConfig;

pub(super) fn project(test: &TestHub) -> DsnParts {
    let create = HubRequest::ProjectsCreate(ProjectCreate {
        auth: auth(),
        name: "Shop".into(),
    });
    reply(&test.hub, create)
}

pub(super) fn event(message: &str, extra: serde_json::Value) -> Accepted {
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
        offset: 0,
        text: None,
    };
    listed(test, query)
}

/// The issues `hub.issues.list` streams for `query`; every CHUNK echoes
/// the query's offset.
fn listed(test: &TestHub, query: IssuesQuery) -> Vec<IssueRow> {
    let offset = query.offset;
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
            let chunk = from_payload::<IssuesChunk>(&frame.payload).unwrap();
            assert_eq!(chunk.offset, Some(offset));
            chunk.issues
        })
        .collect()
}

fn titles(rows: &[IssueRow]) -> Vec<&str> {
    rows.iter().map(|row| row.issue.title.as_str()).collect()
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

/// Bytes the issue rows of project 1 take.
fn issue_bytes(test: &TestHub) -> i64 {
    let store = test.hub.store.lock().unwrap();
    store
        .conn
        .query_row(
            "SELECT COALESCE(SUM(octet_length(issue)), 0) FROM issues WHERE project_id = 1",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn a_project_over_its_quota_loses_its_oldest_events_before_any_issue() {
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
    assert_eq!(rows.len(), 60, "dropping events was enough");
    let maps: SourceMapsList = reply(
        &test.hub,
        HubRequest::SourceMapsList(SourceMapsQuery {
            project_id: 1,
            release: None,
        }),
    );
    let store = test.hub.store.lock().unwrap();
    let used: i64 = store
        .conn
        .query_row("SELECT SUM(size) FROM events", [], |row| row.get(0))
        .unwrap();
    assert!(used > 0);
    assert_eq!(maps.event_bytes, Some(used as u64), "the list reports it");
    drop(store);
    let total = used + issue_bytes(&test);
    assert!(total <= 40 * 1024, "{total}");
}

#[test]
fn issue_rows_count_toward_the_quota_and_closed_ones_go_first() {
    let config = HubConfig {
        project_quota_bytes: 16 * 1024,
        ..HubConfig::default()
    };
    let test = hub_with(Net::public(), config);
    project(&test);
    let raise = |name: String| {
        let raised = json!({"exception": {"values": [{"type": name, "value": "x"}]}});
        test.hub.ingest(event("x", raised));
        test.clock.advance(1_000);
    };
    for n in 0..10 {
        raise(format!("E{n}"));
    }
    for row in issues(&test, None, IssueSort::LastSeen).iter().take(5) {
        set_state(&test, row.id, IssueAction::Resolve);
    }
    for n in 0..100 {
        raise(format!("F{n}"));
    }
    let store = test.hub.store.lock().unwrap();
    let events: i64 = store
        .conn
        .query_row("SELECT COALESCE(SUM(size), 0) FROM events", [], |row| {
            row.get(0)
        })
        .unwrap();
    drop(store);
    let total = events + issue_bytes(&test);
    assert!(total <= 16 * 1024, "{total}");
    let rows = issues(&test, None, IssueSort::LastSeen);
    assert!(rows.len() > 10, "{}", rows.len());
    assert!(
        rows.iter()
            .all(|row| row.issue.state == IssueState::Unresolved),
        "the resolved issues went first, though newer"
    );
    let open: Vec<String> = (0..100)
        .rev()
        .map(|n| format!("F{n}: x"))
        .chain((0..5).rev().map(|n| format!("E{n}: x")))
        .collect();
    assert_eq!(
        titles(&rows),
        open[..rows.len()],
        "then the oldest open ones"
    );
}

#[test]
fn the_size_cap_drops_closed_issues_but_keeps_open_ones() {
    let config = HubConfig {
        store_cap_bytes: 1024 * 1024 + 512 * 1024,
        ..HubConfig::default()
    };
    let test = hub_with(Net::public(), config);
    project(&test);
    for n in 0..100 {
        let raised = json!({"exception": {"values": [{"type": format!("E{n}"), "value": "x"}]}});
        test.hub.ingest(event("x", raised));
        test.clock.advance(1_000);
    }
    let seen: Vec<String> = (0..MAX_RELEASES).map(|n| format!("{n:0>200}")).collect();
    let store = test.hub.store.lock().unwrap();
    store
        .conn
        .execute(
            "UPDATE issues SET issue = json_set(issue, '$.releases', json(?1),
                                                '$.environments', json(?1))",
            [serde_json::to_string(&seen).unwrap()],
        )
        .unwrap();
    store
        .conn
        .execute("UPDATE issues SET state = 'resolved' WHERE id <= 95", [])
        .unwrap();
    assert!(store.used_bytes().unwrap() > store.budget_bytes());
    let pruned = store.prune(test.hub.now_ms()).unwrap();
    assert!(store.used_bytes().unwrap() <= store.budget_bytes());
    assert_eq!(pruned.issues, 95);
    drop(store);
    let rows = issues(&test, None, IssueSort::LastSeen);
    assert_eq!(
        titles(&rows),
        ["E99: x", "E98: x", "E97: x", "E96: x", "E95: x"]
    );
}

#[test]
fn a_project_without_events_reports_no_event_bytes_used() {
    let test = hub();
    project(&test);
    let maps: SourceMapsList = reply(
        &test.hub,
        HubRequest::SourceMapsList(SourceMapsQuery {
            project_id: 1,
            release: None,
        }),
    );
    assert_eq!(maps.event_bytes, Some(0));
}

#[test]
fn issues_are_paged_by_offset_across_chunks() {
    let test = hub();
    project(&test);
    for n in 0..210 {
        let raised = json!({"exception": {"values": [{"type": format!("E{n}"), "value": "x"}]}});
        test.hub.ingest(event("x", raised));
        test.clock.advance(1_000);
    }
    let page = |offset, limit| {
        let query = IssuesQuery {
            project_id: 1,
            state: None,
            sort: IssueSort::LastSeen,
            limit,
            offset,
            text: None,
        };
        listed(&test, query)
    };
    assert_eq!(titles(&page(2, 2)), ["E207: x", "E206: x"]);
    let rest = page(5, 1_000);
    assert_eq!(
        rest.len(),
        205,
        "the offset skips only before the first chunk"
    );
    let expected: Vec<String> = (0..205).rev().map(|n| format!("E{n}: x")).collect();
    assert_eq!(titles(&rest), expected);
    assert!(page(210, 10).is_empty());
}

#[test]
fn a_page_of_issues_too_large_for_one_frame_is_split_across_chunks() {
    let test = hub();
    project(&test);
    for n in 0..80 {
        let raised = json!({"exception": {"values": [{"type": format!("E{n}"), "value": "x"}]}});
        test.hub.ingest(event("x", raised));
        test.clock.advance(1_000);
    }
    // Fifty releases and fifty environments of 200 bytes, as fifty events
    // can leave them: about 20 KiB an issue, 1.6 MiB for the page.
    let seen: Vec<String> = (0..MAX_RELEASES).map(|n| format!("{n:0>200}")).collect();
    test.hub
        .store
        .lock()
        .unwrap()
        .conn
        .execute(
            "UPDATE issues SET issue = json_set(issue, '$.releases', json(?1),
                                                '$.environments', json(?1))",
            [serde_json::to_string(&seen).unwrap()],
        )
        .unwrap();
    let query = IssuesQuery {
        project_id: 1,
        state: None,
        sort: IssueSort::LastSeen,
        limit: 200,
        offset: 0,
        text: None,
    };
    let rows = listed(&test, query);
    let expected: Vec<String> = (0..80).rev().map(|n| format!("E{n}: x")).collect();
    assert_eq!(titles(&rows), expected);
    assert!(rows
        .iter()
        .all(|row| row.issue.releases.len() == MAX_RELEASES));
}

#[test]
fn issues_are_searched_in_title_and_culprit_without_case_or_sql_wildcards() {
    let test = hub();
    project(&test);
    test.hub.ingest(event("'sku-1'", json!({})));
    test.hub.ingest(event(
        "x",
        json!({"transaction": "Checkout_Page",
               "exception": {"values": [{"type": "TypeError", "value": "100% off"}]}}),
    ));
    test.hub.ingest(event(
        "x",
        json!({"exception": {"values": [{"type": "ValueError", "value": "1000 off"}]}}),
    ));
    let search = |text: &str| {
        let query = IssuesQuery {
            project_id: 1,
            state: None,
            sort: IssueSort::LastSeen,
            limit: 100,
            offset: 0,
            text: Some(text.into()),
        };
        let mut found: Vec<String> = titles(&listed(&test, query))
            .into_iter()
            .map(str::to_owned)
            .collect();
        found.sort();
        found
    };
    assert_eq!(search("keyERROR"), ["KeyError: 'sku-1'"]);
    assert_eq!(search(" CART.PY "), ["KeyError: 'sku-1'"], "the culprit");
    assert_eq!(search("checkout_page"), ["TypeError: 100% off"]);
    assert_eq!(search("100%"), ["TypeError: 100% off"], "% is literal");
    assert_eq!(search("t_page"), ["TypeError: 100% off"], "_ is literal");
    assert_eq!(
        search(": 'sku"),
        ["KeyError: 'sku-1'"],
        "a quote is literal"
    );
    assert_eq!(search("   ").len(), 3, "blank text filters nothing");
    assert!(search("nothing like it").is_empty());
}

#[test]
fn a_too_long_search_or_too_far_offset_is_refused() {
    let test = hub();
    project(&test);
    let query = |offset, text: String| IssuesQuery {
        project_id: 1,
        state: None,
        sort: IssueSort::LastSeen,
        limit: 10,
        offset,
        text: Some(text),
    };
    let long = "a".repeat(MAX_ISSUE_TEXT + 1);
    let request = HubRequest::IssuesList(query(0, long));
    assert_eq!(refused(&test.hub, request), ErrorCode::BadParams);
    let request = HubRequest::IssuesList(query(MAX_ISSUE_OFFSET + 1, String::new()));
    assert_eq!(refused(&test.hub, request), ErrorCode::BadParams);
    let padded = format!("  {}  ", "a".repeat(MAX_ISSUE_TEXT));
    assert!(
        listed(&test, query(MAX_ISSUE_OFFSET, padded)).is_empty(),
        "the limits themselves are allowed and spaces around the text do not count"
    );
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
