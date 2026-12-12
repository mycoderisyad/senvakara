//! The Uptime calls against the fake hub.

use senvakara_monitor_core::protocol::{IncidentRow, MaintenanceEntry, ResultsTier, Role, Target};
use senvakara_monitor_core::uptime::{CheckResult, MaintenanceWindow, Status};

use super::{endpoint, heartbeat, http, hub_world};
use crate::monitoring::hub::checks::PAUSE_LABEL;

#[tokio::test]
async fn a_check_is_added_linked_edited_paused_and_removed_on_the_hub() {
    let w = hub_world(&[Role::HubUptime]);
    let site = endpoint(&w);
    let saved = w
        .app
        .monitoring_hub_add_check(http("Shop", Some(site.id.clone())))
        .await
        .unwrap();
    assert!(saved.heartbeat.is_none());
    assert_eq!(saved.check.component_id.as_deref(), Some(site.id.as_str()));
    let id = saved.check.spec.id.clone();
    assert!(id.starts_with("chk-"), "{id}");
    assert_eq!(w.fake.hub.checks.lock().unwrap().0, 1);

    let mut renamed = http("Shop front", Some(site.id.clone()));
    renamed.interval_secs = 120;
    let edited = w
        .app
        .monitoring_hub_edit_check(id.clone(), renamed)
        .await
        .unwrap();
    assert_eq!(edited.check.spec.name, "Shop front");
    assert_eq!(w.fake.hub.checks.lock().unwrap().0, 2);

    w.app
        .monitoring_hub_pause_check(id.clone(), true)
        .await
        .unwrap();
    // The hub's flag, not a window; the check's next edit keeps it.
    assert!(w.fake.hub.checks.lock().unwrap().1[0].paused);
    assert!(w.fake.hub.windows.lock().unwrap().is_empty());
    let listed = w.app.monitoring_hub_checks().await.unwrap();
    assert!(listed.checks[0].paused && listed.checks[0].spec.paused);
    let json = serde_json::to_string(&listed.checks[0]).unwrap();
    assert_eq!(json.matches("\"paused\"").count(), 1, "{json}");
    w.app
        .monitoring_hub_edit_check(id.clone(), http("Shop front", Some(site.id.clone())))
        .await
        .unwrap();
    assert!(w.fake.hub.checks.lock().unwrap().1[0].paused);
    // The user's own windows do not show the pause, and keep it.
    assert!(w.app.monitoring_hub_maintenance().await.unwrap().is_empty());
    let nightly = MaintenanceEntry {
        check_id: None,
        window: MaintenanceWindow::Weekly {
            weekday: 0,
            start_minute: 120,
            duration_mins: 60,
        },
        label: "Backups".into(),
    };
    let kept = w
        .app
        .monitoring_hub_set_maintenance(vec![nightly.clone()])
        .await
        .unwrap();
    assert_eq!(kept, vec![nightly]);
    assert_eq!(w.fake.hub.windows.lock().unwrap().len(), 1);
    w.app
        .monitoring_hub_pause_check(id.clone(), false)
        .await
        .unwrap();
    assert!(!w.app.monitoring_hub_checks().await.unwrap().checks[0].paused);
    assert!(!w.fake.hub.checks.lock().unwrap().1[0].paused);

    w.app.monitoring_hub_remove_check(id.clone()).await.unwrap();
    assert!(w.fake.hub.checks.lock().unwrap().1.is_empty());
    let links = w.app.state.db.lock().unwrap().hub_check_links().unwrap();
    assert!(links.is_empty());
    let missing = w.app.monitoring_hub_remove_check(id).await.unwrap_err();
    assert!(
        missing.message.contains("no such check"),
        "{}",
        missing.message
    );
}

#[tokio::test]
async fn a_hub_older_than_the_pause_flag_gets_the_old_pause_window() {
    let w = hub_world(&[Role::HubUptime]);
    *w.fake.hub.old.lock().unwrap() = true;
    let id = w
        .app
        .monitoring_hub_add_check(http("Shop", None))
        .await
        .unwrap()
        .check
        .spec
        .id;
    w.app
        .monitoring_hub_pause_check(id.clone(), true)
        .await
        .unwrap();
    assert!(!w.fake.hub.checks.lock().unwrap().1[0].paused);
    let windows = w.fake.hub.windows.lock().unwrap().clone();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].label, PAUSE_LABEL);
    assert_eq!(windows[0].check_id.as_deref(), Some(id.as_str()));
    assert!(w.app.monitoring_hub_checks().await.unwrap().checks[0].paused);

    // Resumed: the window goes. A newer hub with an old window loses it too.
    w.app
        .monitoring_hub_pause_check(id.clone(), false)
        .await
        .unwrap();
    assert!(w.fake.hub.windows.lock().unwrap().is_empty());
    assert!(!w.app.monitoring_hub_checks().await.unwrap().checks[0].paused);
    w.app
        .monitoring_hub_pause_check(id.clone(), true)
        .await
        .unwrap();
    *w.fake.hub.old.lock().unwrap() = false;
    w.app
        .monitoring_hub_pause_check(id.clone(), true)
        .await
        .unwrap();
    assert!(w.fake.hub.windows.lock().unwrap().is_empty());
    assert!(w.fake.hub.checks.lock().unwrap().1[0].paused);
}

#[tokio::test]
async fn a_heartbeat_token_is_made_here_shown_once_and_kept_on_edits() {
    let w = hub_world(&[Role::HubUptime]);
    w.app
        .monitoring_hub_set_public_url(Some("https://hub.example.org/".into()))
        .unwrap();
    let saved = w
        .app
        .monitoring_hub_add_check(heartbeat("Nightly backup"))
        .await
        .unwrap();
    let token = saved.heartbeat.clone().expect("a token");
    assert_eq!(token.token.len(), 64);
    assert_ne!(token.token, "ignored-from-the-user-ignored-from-the-user");
    assert_eq!(
        token.ping_url.as_deref(),
        Some(format!("https://hub.example.org/hb/{}", token.token).as_str())
    );
    assert!(!format!("{saved:?}").contains(&token.token));
    let id = saved.check.spec.id.clone();
    assert_eq!(w.fake.hub.tokens.lock().unwrap()[&id], token.token);
    // The answer and the list never carry it back.
    assert!(matches!(
        saved.check.spec.target,
        Target::Heartbeat { token: None, .. }
    ));

    let edited = w
        .app
        .monitoring_hub_edit_check(id.clone(), heartbeat("Nightly backups"))
        .await
        .unwrap();
    assert!(edited.heartbeat.is_none());
    assert_eq!(w.fake.hub.tokens.lock().unwrap()[&id], token.token);

    let renewed = w
        .app
        .monitoring_hub_renew_heartbeat(id.clone())
        .await
        .unwrap();
    assert_ne!(renewed.token, token.token);
    assert_eq!(w.fake.hub.tokens.lock().unwrap()[&id], renewed.token);
}

#[tokio::test]
async fn a_check_the_hub_would_refuse_is_named_before_it_is_sent() {
    let w = hub_world(&[Role::HubUptime]);
    let mut fast = http("Shop", None);
    fast.interval_secs = 5;
    let error = w.app.monitoring_hub_add_check(fast).await.unwrap_err();
    assert!(!error.message.is_empty());
    assert_eq!(w.fake.count("hub.checks.get"), 0);
    let bad_link = w
        .app
        .monitoring_hub_link_check("chk-1".into(), Some("nope".into()))
        .unwrap_err();
    assert!(!bad_link.message.is_empty());
}

#[tokio::test]
async fn results_stream_in_chunks_and_incidents_page_by_id() {
    let w = hub_world(&[Role::HubUptime]);
    *w.fake.hub.results.lock().unwrap() =
        (0..2_500).map(|i| CheckResult::up(1_000 + i, 20)).collect();
    let view = w
        .app
        .monitoring_hub_results("c1".into(), 0, 10_000, ResultsTier::Auto)
        .await
        .unwrap();
    assert_eq!(view.results.len(), 2_500);
    assert_eq!(view.tier, ResultsTier::Raw);
    assert!(!view.truncated);
    assert!(w
        .app
        .monitoring_hub_results("c1".into(), 5, 5, ResultsTier::Raw)
        .await
        .is_err());

    *w.fake.hub.incidents.lock().unwrap() = (1..=7)
        .map(|id| IncidentRow {
            id,
            check_id: "c1".into(),
            started_ms: id * 1_000,
            ended_ms: None,
            cause: format!("status 502 {}", "x".repeat(2_000)),
            failed_checks: 3,
        })
        .collect();
    let mut pages = Vec::new();
    let mut before = None;
    loop {
        let page = w
            .app
            .monitoring_hub_incidents(Some("c1".into()), before, 3)
            .await
            .unwrap();
        pages.push(page.incidents.iter().map(|i| i.id).collect::<Vec<_>>());
        assert!(page.incidents.iter().all(|i| i.cause.len() <= 512));
        match page.next_before_id {
            Some(id) => before = Some(id),
            None => break,
        }
    }
    assert_eq!(pages, vec![vec![7, 6, 5], vec![4, 3, 2], vec![1]]);

    let uptime = w
        .app
        .monitoring_hub_availability("c1".into(), 0, 1_000)
        .await
        .unwrap();
    assert_eq!(uptime.percent, Some(90.0));
}

#[tokio::test]
async fn an_endpoint_shows_the_worst_of_its_checks_that_are_not_paused() {
    use senvakara_monitor_core::protocol::CheckStatus;
    let w = hub_world(&[Role::HubUptime]);
    let site = endpoint(&w);
    for id in ["a", "b", "c"] {
        w.app
            .monitoring_hub_link_check(id.into(), Some(site.id.clone()))
            .unwrap();
    }
    let status = |id: &str, status: Status, days_left: Option<i64>| CheckStatus {
        id: id.into(),
        name: "x\u{7}y".into(),
        kind: "http".into(),
        status,
        last: None,
        open_incident: None,
        days_left,
        paused: false,
    };
    // `c` is paused by the hub's flag: its 3 days left do not count.
    *w.fake.hub.status.lock().unwrap() = vec![
        status("a", Status::Up, Some(40)),
        status("b", Status::Down, Some(12)),
        CheckStatus {
            paused: true,
            ..status("c", Status::Down, Some(3))
        },
    ];
    let states = w.app.monitoring_hub_endpoint_states().await.unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].status, Status::Down);
    assert_eq!(states[0].days_left, Some(12));
    assert_eq!(states[0].check_ids, ["a", "b", "c"]);
    let listed = w.app.monitoring_hub_check_status().await.unwrap();
    assert_eq!(listed[0].name, "x y");
    let paused: Vec<bool> = listed.iter().map(|c| c.paused).collect();
    assert_eq!(paused, [false, false, true]);

    // A cached answer serves the next 30 s; a hub gone after that is said.
    let asked = w.fake.count("hub.status");
    w.app.monitoring_hub_endpoint_states().await.unwrap();
    assert_eq!(w.fake.count("hub.status"), asked);
}

#[tokio::test]
async fn too_many_results_are_cut_and_said_so() {
    let w = hub_world(&[Role::HubUptime]);
    *w.fake.hub.results.lock().unwrap() = (0..(crate::monitoring::hub::MAX_CHECK_RESULTS as i64
        + 1_500))
        .map(|i| CheckResult::up(i, 20))
        .collect();
    let view = w
        .app
        .monitoring_hub_results("c1".into(), 0, i64::MAX, ResultsTier::Raw)
        .await
        .unwrap();
    assert!(view.truncated);
    assert_eq!(
        view.results.len(),
        crate::monitoring::hub::MAX_CHECK_RESULTS
    );
}
