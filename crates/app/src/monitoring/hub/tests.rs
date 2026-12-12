//! The hub client through the App against the fake agent with its hub
//! roles (`agent/tests/fake_hub.rs`): every call, a role that is off, a
//! hub that cannot be reached, a refused secret, paging, the alert
//! catch-up by cursor and answers that are too large.

mod alerts;
mod errors;
mod uptime;

use senvakara_core::ErrorCode;
use senvakara_monitor_core::protocol::{HttpMethod, HttpTarget, Role, SecretHash, Target};
use senvakara_storage::ComponentRecord;

use super::setup::{self, HubOptions};
use super::CheckDraft;
use crate::monitoring::agent::tests::app::{world, World};
use crate::monitoring::agent::tests::Mode;

/// The test world with its host chosen as the hub and `roles` on.
fn hub_world(roles: &[Role]) -> World {
    let w = world();
    *w.fake.roles.lock().unwrap() = roles.to_vec();
    w.app.monitoring_hub_choose(w.host.clone()).unwrap();
    w
}

/// A web endpoint of a new app.
fn endpoint(w: &World) -> ComponentRecord {
    let site = w.app.monitoring_add_app("Site".into()).unwrap().id;
    w.app
        .monitoring_hub_add_endpoint(site, "Shop front".into(), "https://shop.example.org".into())
        .unwrap()
}

fn http(name: &str, component_id: Option<String>) -> CheckDraft {
    CheckDraft {
        name: name.into(),
        interval_secs: 60,
        timeout_secs: 10,
        window: Default::default(),
        allow_private: false,
        target: Target::Http(HttpTarget {
            url: "https://shop.example.org/health".into(),
            method: HttpMethod::Get,
            accepted: vec!["200-299".into()],
            body: None,
            follow_redirects: false,
            max_body_bytes: 64 * 1024,
        }),
        component_id,
    }
}

fn heartbeat(name: &str) -> CheckDraft {
    CheckDraft {
        target: Target::Heartbeat {
            token: Some("ignored-from-the-user-ignored-from-the-user".into()),
            period_secs: 3600,
            grace_secs: 300,
        },
        ..http(name, None)
    }
}

#[tokio::test]
async fn without_a_chosen_hub_each_call_says_how_to_set_one_up() {
    let w = world();
    let error = w.app.monitoring_hub_checks().await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message.contains("No hub is set up"),
        "{}",
        error.message
    );
    let status = w.app.monitoring_hub_status(false).await.unwrap();
    assert_eq!(status.state, super::HubState::NotSetUp);
    assert_eq!(w.fake.count("hub.checks.get"), 0);
}

#[tokio::test]
async fn a_role_that_is_off_is_named_before_the_hub_is_asked() {
    let w = hub_world(&[Role::HubUptime]);
    let error = w.app.monitoring_hub_projects().await.unwrap_err();
    assert_eq!(error.code, ErrorCode::UnsupportedCapability);
    assert!(error.message.contains("Error intake"), "{}", error.message);
    assert_eq!(w.fake.count("hub.projects.list"), 0);
    assert!(w.app.monitoring_hub_checks().await.is_ok());

    let status = w.app.monitoring_hub_status(false).await.unwrap();
    assert!(status.uptime && !status.errors, "{status:?}");
    assert!(status.reachable);
}

#[tokio::test]
async fn a_host_without_hub_roles_is_not_a_hub() {
    let w = hub_world(&[]);
    let error = w.app.monitoring_hub_check_status().await.unwrap_err();
    assert_eq!(error.code, ErrorCode::UnsupportedCapability);
    let status = w.app.monitoring_hub_status(false).await.unwrap();
    assert_eq!(status.state, super::HubState::NoHubRoles, "{status:?}");
}

#[tokio::test]
async fn a_hub_that_cannot_be_reached_says_why() {
    use crate::monitoring::agent::tests::Finding;
    let w = hub_world(&[Role::HubUptime]);
    *w.dialler.finding.lock().unwrap() = Some(Finding::NotInstalled);
    let error = w.app.monitoring_hub_checks().await.unwrap_err();
    assert_eq!(error.code, ErrorCode::HostOffline);
    assert!(
        error.message.starts_with("The hub cannot be reached: "),
        "{}",
        error.message
    );
    assert!(error.message.contains("not installed"), "{}", error.message);
}

#[tokio::test]
async fn a_refused_secret_names_the_next_step_and_nothing_is_written() {
    let w = hub_world(&[Role::HubUptime]);
    *w.fake.secret.lock().unwrap() = SecretHash::from_hex(&"ab".repeat(32));
    let error = w
        .app
        .monitoring_hub_add_check(http("Shop", None))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthorized);
    assert!(
        error.message.contains("set the agent up again"),
        "{}",
        error.message
    );
    assert!(w.fake.hub.checks.lock().unwrap().1.is_empty());
}

#[tokio::test]
async fn an_answer_larger_than_a_frame_ends_the_call_with_a_sentence() {
    let w = hub_world(&[Role::HubUptime]);
    // Reach the hub once so the connection is up, then break its answers.
    w.app.monitoring_hub_checks().await.unwrap();
    *w.fake.mode.lock().unwrap() = Mode::Oversize;
    let error = w.app.monitoring_hub_check_status().await.unwrap_err();
    assert_eq!(error.code, ErrorCode::HostOffline);
    assert!(!error.message.is_empty());
}

#[test]
fn the_hub_workflow_checks_out_and_carries_no_secret() {
    let options = HubOptions {
        domain: Some("hub.example.org".into()),
        publish: setup::Publish::Caddy,
        ..HubOptions::default()
    };
    let graph = setup::graph("host-1", &options);
    let checked = senvakara_workflow::validate(&graph, crate::workflows::catalog())
        .unwrap_or_else(|problems| panic!("{problems:?}"));
    assert!(checked.iter().any(|n| n.module == setup::MODULE));
    let json = serde_json::to_string(&graph).unwrap();
    assert!(json.contains("hub.example.org"));
    assert!(!json.contains("secret"));
}
