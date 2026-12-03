//! A host whose connection goes away (findings of 2026-12-04): an exec that
//! went out and then failed is Lost and never tried again, a step after a
//! dropped connection signs in again, and a reconnect forgets the cached
//! sudo password (ADR-036, ADR-037).

use super::fake_host::{self, Ends, Replies, ROOMY, UBUNTU_FACTS};
use super::guard::real_host;
use super::ssh::{redis, run_steps, with_host, How};
use crate::wfrun::{RunEvent, StepStatus};
use senvakara_adapters_ssh::Secret;
use senvakara_workflow::{FailureKind, Workflow};
use std::time::Duration;

fn replies(check: Ends) -> Replies {
    Replies {
        sudo_accepts: true,
        check,
        apply: Ends::Exit(0),
        preflight: ROOMY,
        facts: UBUNTU_FACTS,
        health: "",
    }
}

fn how() -> How {
    How {
        cancel_when: None,
        dry_run: false,
        sudo: Some("hunter2-sudo"),
        service_op: None,
    }
}

/// The last event of the step of `node`: (status, failure kind, attempt).
fn end_of(events: &[RunEvent], node: &str) -> (StepStatus, Option<FailureKind>, u8) {
    events
        .iter()
        .rev()
        .find_map(|e| match e {
            RunEvent::Step {
                node_id,
                status,
                failure_kind,
                attempt,
                ..
            } if node_id == node => Some((*status, *failure_kind, *attempt)),
            _ => None,
        })
        .expect("a step event")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exec_that_went_out_and_then_failed_on_stdin_is_lost_and_not_retried() {
    let (app, host_id, dir) = with_host(22);
    // Eight bytes of stdin at a time: the sudo password line of check.sh,
    // the step's first script, waits for the host, which stops reading once
    // it took the exec.
    let fake = fake_host::start_with_window(replies(Ends::Exit(10)), Some(8)).await;
    app.state.insert_live(&host_id, fake.conn.clone());
    fake.knobs.lock().unwrap().stall_on_exec = Some("-check.sh".into());
    let mut node = redis(&host_id);
    node.timeout_secs = Some(3);
    let ran = run_steps(&app, Workflow::default(), vec![node], how()).await;
    assert_eq!(ran.end(), (StepStatus::Failed, Some(FailureKind::Lost), 1));
    assert_eq!(fake.commands_with("-check.sh").len(), 1);
    assert!(fake.commands_with("-apply.sh").is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_after_a_dropped_connection_signs_in_again_and_runs() {
    let (app, host_id, dir, fake) = real_host(replies(Ends::Exit(0))).await;
    // The host goes away right after the first step's check answered.
    fake.knobs.lock().unwrap().drop_after = Some("/one-".into());
    let mut one = redis(&host_id);
    one.id = "one".into();
    let mut two = redis(&host_id);
    two.id = "two".into();
    let ran = run_steps(&app, Workflow::default(), vec![one, two], how()).await;
    assert_eq!(end_of(&ran.events, "one").0, StepStatus::Succeeded);
    assert_eq!(end_of(&ran.events, "two").0, StepStatus::Succeeded);
    let said = ran.events.iter().any(|e| {
        matches!(e, RunEvent::Log { text, .. } if text.contains("was closed; connecting again"))
    });
    assert!(said, "{:?}", ran.events);
    // The second step ran its own check on the new connection.
    assert_eq!(fake.commands_with("/two-").len(), 1);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_dropped_and_opened_again_forgets_the_cached_sudo_password() {
    let (app, host_id, dir, _fake) = real_host(replies(Ends::Exit(0))).await;
    let first = app.state.connection(&host_id).await.unwrap();
    app.state
        .sudo_cache
        .store(&host_id, &Secret::new("cached".to_string()));
    first.close().await.unwrap();
    for _ in 0..100 {
        if first.is_closed() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(first.is_closed());
    let second = app.state.connection(&host_id).await.unwrap();
    assert!(!std::sync::Arc::ptr_eq(&first, &second));
    assert!(app.state.sudo_cache.hosts().is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}
