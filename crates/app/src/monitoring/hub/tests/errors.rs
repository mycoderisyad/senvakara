//! The Errors and source map calls against the fake hub.

use senvakara_core::ErrorCode;
use senvakara_monitor_core::envelope::Level;
use senvakara_monitor_core::grouping::{Issue, IssueState};
use senvakara_monitor_core::protocol::{
    EventFull, IssueAction, IssueRow, ReleaseMaps, Role, MAX_ISSUE_OFFSET,
};
use serde_json::json;

use super::hub_world;
use crate::monitoring::hub::IssueFilter;

fn issue(id: i64, title: &str) -> IssueRow {
    IssueRow {
        id,
        project_id: 1,
        issue: Issue {
            hash: format!("{id:032x}"),
            title: title.into(),
            culprit: "app/checkout.js in pay".into(),
            state: IssueState::Unresolved,
            count: id as u64,
            first_seen_ms: 1_000,
            last_seen_ms: 1_000 + id,
            level: Level::Error,
            releases: vec!["1.0.0".into()],
            environments: vec!["production".into()],
        },
    }
}

fn filter(offset: u32, limit: u32, text: Option<&str>) -> IssueFilter {
    IssueFilter {
        project_id: 1,
        state: None,
        sort: Default::default(),
        text: text.map(str::to_string),
        offset,
        limit,
    }
}

#[tokio::test]
async fn a_project_gets_a_component_a_dsn_and_keys_that_rotate() {
    let w = hub_world(&[Role::HubErrors]);
    w.app
        .monitoring_hub_set_public_url(Some("https://hub.example.org".into()))
        .unwrap();
    let shop = w.app.monitoring_add_app("Shop errors".into()).unwrap().id;
    let created = w
        .app
        .monitoring_hub_create_project("Checkout".into(), Some(shop.clone()))
        .await
        .unwrap();
    let project = created.project.clone();
    let component = created.component.expect("a component");
    assert_eq!(component.kind, "error_project");
    assert_eq!(component.locator, project.id.to_string());
    assert_eq!(project.component_id.as_deref(), Some(component.id.as_str()));
    assert_eq!(
        project.dsns,
        vec![format!(
            "https://{}@hub.example.org/{}",
            project.public_keys[0], project.id
        )]
    );
    // Its alerts come with it.
    let rules = w.app.monitoring_rules(shop).unwrap();
    assert!(rules
        .iter()
        .any(|r| r.rule.signal.as_str() == "errors.newest_issue"));

    let old = project.public_keys[0].clone();
    let refused = w
        .app
        .monitoring_hub_revoke_key(project.id, old.clone())
        .await
        .unwrap_err();
    assert!(refused.message.contains("only key"), "{}", refused.message);
    let rotated = w.app.monitoring_hub_add_key(project.id).await.unwrap();
    assert_eq!(rotated.public_keys.len(), 2);
    let after = w
        .app
        .monitoring_hub_revoke_key(project.id, old.clone())
        .await
        .unwrap();
    assert!(!after.public_keys.contains(&old));
    assert_eq!(after.dsns.len(), 1);

    w.app
        .monitoring_hub_delete_project(project.id)
        .await
        .unwrap();
    assert!(w.app.monitoring_hub_projects().await.unwrap().is_empty());
    let gone = w.app.state.db.lock().unwrap().get_component(&component.id);
    assert!(gone.is_err());
}

#[tokio::test]
async fn issues_page_and_search_on_the_hub_or_here_for_an_old_hub() {
    for old in [false, true] {
        issues_page_by_offset_and_filter_by_text(old).await;
    }
}

async fn issues_page_by_offset_and_filter_by_text(old: bool) {
    let w = hub_world(&[Role::HubErrors]);
    *w.fake.hub.old.lock().unwrap() = old;
    *w.fake.hub.issues.lock().unwrap() = (1..=230)
        .map(|id| {
            let title = if id % 10 == 0 {
                "TypeError: card"
            } else {
                "Timeout"
            };
            issue(id, title)
        })
        .collect();
    let first = w
        .app
        .monitoring_hub_issues(filter(0, 100, None))
        .await
        .unwrap();
    assert_eq!(first.issues.len(), 100, "old hub: {old}");
    assert!(first.more && !first.capped);
    // Newest first, as the hub sorts.
    assert_eq!(first.issues[0].id, 230);
    let last = w
        .app
        .monitoring_hub_issues(filter(200, 100, None))
        .await
        .unwrap();
    assert_eq!(last.issues.len(), 30);
    assert!(!last.more);
    assert_eq!(last.issues[29].id, 1);

    let found = w
        .app
        .monitoring_hub_issues(filter(0, 50, Some("typeerror")))
        .await
        .unwrap();
    assert_eq!(found.issues.len(), 23);
    assert!(found
        .issues
        .iter()
        .all(|i| i.issue.title.starts_with("TypeError")));
    let second = w
        .app
        .monitoring_hub_issues(filter(10, 10, Some("  TYPEERROR ")))
        .await
        .unwrap();
    let ids: Vec<i64> = second.issues.iter().map(|i| i.id).collect();
    assert_eq!(ids, [130, 120, 110, 100, 90, 80, 70, 60, 50, 40]);
    assert!(second.more);
    let by_culprit = w
        .app
        .monitoring_hub_issues(filter(0, 5, Some("CHECKOUT.JS")))
        .await
        .unwrap();
    assert_eq!(by_culprit.issues.len(), 5);
    let too_long = "x".repeat(300);
    assert!(w
        .app
        .monitoring_hub_issues(filter(0, 50, Some(&too_long)))
        .await
        .is_err());
    let too_far = filter(MAX_ISSUE_OFFSET + 1, 50, None);
    assert!(w.app.monitoring_hub_issues(too_far).await.is_err());
}

#[tokio::test]
async fn a_hub_that_pages_itself_lists_past_the_old_cap() {
    let w = hub_world(&[Role::HubErrors]);
    *w.fake.hub.issues.lock().unwrap() = (1..=5_100).map(|id| issue(id, "Boom")).collect();
    let deep = w
        .app
        .monitoring_hub_issues(filter(4_990, 200, Some("boom")))
        .await
        .unwrap();
    assert_eq!(deep.issues.len(), 110);
    assert!(!deep.capped && !deep.more);
    assert_eq!(deep.issues[109].id, 1);
}

#[tokio::test]
async fn more_issues_than_an_old_hub_lists_are_cut_and_said_so() {
    let w = hub_world(&[Role::HubErrors]);
    *w.fake.hub.old.lock().unwrap() = true;
    *w.fake.hub.issues.lock().unwrap() = (1..=5_100).map(|id| issue(id, "Boom")).collect();
    let page = w
        .app
        .monitoring_hub_issues(filter(0, 10, Some("boom")))
        .await
        .unwrap();
    assert_eq!(page.issues.len(), 10);
    assert!(page.more);
    let deep = w
        .app
        .monitoring_hub_issues(filter(4_990, 200, Some("boom")))
        .await
        .unwrap();
    assert_eq!(deep.issues.len(), 10);
    assert!(deep.capped && !deep.more);
}

#[tokio::test]
async fn an_issue_opens_with_its_events_and_changes_state() {
    let w = hub_world(&[Role::HubErrors]);
    let mut long = issue(9, &"A".repeat(5_000));
    long.issue.culprit = "line\nbreak".into();
    *w.fake.hub.issues.lock().unwrap() = vec![long];
    let detail = w.app.monitoring_hub_issue(9, 31).await.unwrap();
    assert!(detail.issue.issue.title.len() <= 512);
    assert_eq!(detail.issue.issue.culprit, "line break");
    assert_eq!(detail.events.len(), 3);
    assert!(detail.component_id.is_none());

    let resolved = w
        .app
        .monitoring_hub_set_issue_state(9, IssueAction::Resolve)
        .await
        .unwrap();
    assert_eq!(resolved.issue.state, IssueState::Resolved);
    let missing = w.app.monitoring_hub_issue(10, 1).await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::InvalidInput);
    assert!(
        missing.message.contains("does not have it"),
        "{}",
        missing.message
    );
}

#[tokio::test]
async fn an_event_is_passed_on_as_capped_data() {
    let w = hub_world(&[Role::HubErrors]);
    let frame = json!({
        "filename": "app.js", "function": "pay", "lineno": 3,
        "pre_context": [], "post_context": [],
        "original": {
            "source": "src/pay.ts", "lineno": 10, "colno": 2, "name": "pay",
            "context_line": "throw new Error(\"x\")", "pre_context": [], "post_context": [],
            "in_app": true
        }
    });
    let event = json!({
        "event_id": "0".repeat(32), "level": "error", "platform": "javascript",
        "message": {"formatted": format!("<script>alert(1)</script>{}", "m".repeat(20_000))},
        "exceptions": [{"type": "TypeError", "value": "x", "frames": vec![frame; 300]}],
        "stacktrace": [], "breadcrumbs": [], "tags": [], "contexts": {}, "extra": {},
        "fingerprint": []
    });
    let full = EventFull {
        id: 77,
        issue_id: 9,
        project_id: 1,
        received_ms: 5,
        trimmed: vec!["breadcrumbs".into()],
        event: serde_json::from_value(event).unwrap(),
    };
    *w.fake.hub.event.lock().unwrap() = Some(full);
    let view = w.app.monitoring_hub_event(77).await.unwrap();
    let message = &view.event.message.as_ref().unwrap().formatted;
    assert!(message.starts_with("<script>"), "kept as text, not read");
    assert!(message.len() <= 8 * 1024);
    let frames = &view.event.exceptions[0].frames;
    assert_eq!(frames.len(), 250);
    assert!(view.cut);
    let original = frames[0].original.as_ref().unwrap();
    assert_eq!(original.source.as_deref(), Some("src/pay.ts"));
    assert_eq!(view.trimmed, vec!["breadcrumbs".to_string()]);
}

#[tokio::test]
async fn an_upload_token_is_shown_once_and_maps_are_listed_and_deleted() {
    let w = hub_world(&[Role::HubErrors]);
    let project = w
        .app
        .monitoring_hub_create_project("Web".into(), None)
        .await
        .unwrap()
        .project;
    assert!(project.dsns.is_empty(), "no public address yet");
    let token = w.app.monitoring_hub_upload_token(project.id).await.unwrap();
    assert!(token.upload_token.starts_with("sntrys_"));
    assert!(!format!("{token:?}").contains(&token.upload_token));

    *w.fake.hub.maps.lock().unwrap() = ["1.0.0", "1.1.0"]
        .iter()
        .map(|release| ReleaseMaps {
            release: (*release).into(),
            bundles: 1,
            maps: 4,
            bytes: 1_000,
            last_upload_ms: 1,
        })
        .collect();
    let maps = w
        .app
        .monitoring_hub_sourcemaps(project.id, None)
        .await
        .unwrap();
    assert_eq!(maps.releases.len(), 2);
    assert!(maps.has_token);
    let left = w
        .app
        .monitoring_hub_delete_sourcemaps(project.id, "1.0.0".into())
        .await
        .unwrap();
    assert_eq!(left.releases.len(), 1);
    assert!(w
        .app
        .monitoring_hub_delete_sourcemaps(project.id, "a\nb".into())
        .await
        .is_err());

    *w.fake.hub.event_bytes.lock().unwrap() = 12_345;
    let quota = w.app.monitoring_hub_quota(project.id).await.unwrap();
    assert_eq!(quota.maps_bytes, 1_000);
    assert_eq!(quota.project_bytes, Some(12_345));
    assert!(quota.has_upload_token);
    // A hub older than `event_bytes` leaves it unknown.
    *w.fake.hub.old.lock().unwrap() = true;
    let quota = w.app.monitoring_hub_quota(project.id).await.unwrap();
    assert_eq!(quota.project_bytes, None);
}
