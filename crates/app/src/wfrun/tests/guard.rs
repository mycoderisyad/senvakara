//! Guarded steps against the in-process SSH host (ADR-031, amended
//! 2026-12-04): `prepare.sh` before the rollback is armed and `apply.sh`
//! after it, a rollback that already ran reported as such, and an SSH port
//! moved there and back in one app session. The host is reached through the
//! app's own connection path (key file, pinned host key), as a fresh sign-in
//! needs.

use super::fake_host::{self, Ends, FakeHost, Replies, ROOMY, UBUNTU_FACTS};
use super::ssh::{run_full, How, Ran};
use super::{app_in, checked};
use crate::wfrun::StepStatus;
use crate::App;
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, PrivateKey};
use senvakara_storage::{HostUpsert, Protocol, SshAuth};
use senvakara_workflow::{self as workflow, FailureKind, ParamValue, Workflow};
use std::path::PathBuf;
use std::sync::Arc;

fn replies() -> Replies {
    Replies {
        sudo_accepts: true,
        check: Ends::Exit(0),
        apply: Ends::Exit(0),
        preflight: ROOMY,
        facts: UBUNTU_FACTS,
        health: "",
    }
}

/// An app whose host `web-1` is `fake`, signed in with a key file and the
/// fake's real host key, so the app connects to it on its own.
pub(super) async fn real_host(replies: Replies) -> (Arc<App>, String, PathBuf, FakeHost) {
    let fake = fake_host::start(replies).await;
    let dir = std::env::temp_dir().join(format!("sv-guard-{}", uuid::Uuid::new_v4()));
    let app = app_in(&dir);
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let key_path = dir.join("id_ed25519");
    std::fs::write(
        &key_path,
        key.to_openssh(LineEnding::LF).unwrap().as_bytes(),
    )
    .unwrap();
    let host = HostUpsert {
        display_name: "web-1".into(),
        os_family: "linux".into(),
        protocol: Protocol::Ssh,
        address: "127.0.0.1".into(),
        port: fake.port,
        username: "tester".into(),
        auth: SshAuth::KeyFile {
            path: key_path.display().to_string(),
        },
        group_name: None,
        tags: Vec::new(),
        startup_snippet: None,
    };
    let id = {
        let mut db = app.state.db.lock().unwrap();
        let id = db.create_host(&host).unwrap().id;
        db.trust_host_key(&id, &fake.fingerprint).unwrap();
        id
    };
    (app, id, dir, fake)
}

fn guarded(id: &str, module: &str, host_id: &str) -> workflow::CheckedNode {
    let mut node = checked(id, module);
    node.target = workflow::Binding::Host {
        host_id: host_id.into(),
    };
    node.needs_root = true;
    node
}

async fn run(app: &Arc<App>, node: workflow::CheckedNode) -> Ran {
    let how = How {
        cancel_when: None,
        dry_run: false,
        sudo: Some("hunter2-sudo"),
        service_op: None,
    };
    run_full(app, Workflow::default(), node, how).await
}

fn detail(ran: &Ran) -> String {
    ran.events
        .iter()
        .rev()
        .find_map(|e| match e {
            crate::wfrun::RunEvent::Step { detail, .. } => detail.clone(),
            _ => None,
        })
        .unwrap_or_default()
}

/// The index of the first command holding `needle`.
fn first(fake: &FakeHost, needle: &str) -> usize {
    let commands = fake.seen.lock().unwrap().commands.clone();
    commands
        .iter()
        .position(|c| c.contains(needle))
        .unwrap_or_else(|| panic!("no command holds {needle}: {commands:?}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn prepare_runs_before_the_guard_is_armed_and_apply_after_it() {
    let (app, host_id, dir, fake) = real_host(replies()).await;
    fake.knobs.lock().unwrap().checks = [10, 0].into();
    let ran = run(&app, guarded("fw", "networking.firewall", &host_id)).await;
    assert_eq!(
        ran.end(),
        (StepStatus::Succeeded, None, 1),
        "{}",
        detail(&ran)
    );
    let prepare = first(&fake, "-prepare.sh");
    let arm = first(&fake, "systemd-run");
    let apply = first(&fake, "-apply.sh");
    assert!(prepare < arm && arm < apply, "{prepare} {arm} {apply}");
    // The normal path still ends with the sign-in proof and the disarm.
    assert!(first(&fake, "the rollback already ran") > apply);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_that_ran_before_the_disarm_fails_the_step_and_rechecks_the_host() {
    let (app, host_id, dir, fake) = real_host(replies()).await;
    {
        let mut knobs = fake.knobs.lock().unwrap();
        knobs.checks = [10, 0, 0].into();
        knobs.exits = vec![("the rollback already ran".into(), 5)];
    }
    let ran = run(&app, guarded("fw", "networking.firewall", &host_id)).await;
    assert_eq!(ran.end(), (StepStatus::Failed, Some(FailureKind::Lost), 1));
    let text = detail(&ran);
    assert!(
        text.contains("ran while the change was still being applied"),
        "{text}"
    );
    assert!(text.contains("check its state"), "{text}");
    assert!(
        text.ends_with("check.sh now says the change is in place."),
        "{text}"
    );
    assert!(!text.contains("restored its previous settings"), "{text}");
    // Before, after the apply, and once more after the rollback was found.
    assert_eq!(fake.commands_with("-check.sh").len(), 3);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_apply_whose_rollback_already_ran_is_not_called_a_restore() {
    let (app, host_id, dir, fake) = real_host(Replies {
        apply: Ends::Exit(1),
        ..replies()
    })
    .await;
    {
        let mut knobs = fake.knobs.lock().unwrap();
        knobs.checks = [10, 10].into();
        knobs.exits = vec![("the rollback had already run".into(), 5)];
    }
    let ran = run(&app, guarded("fw", "networking.firewall", &host_id)).await;
    assert_eq!(ran.end(), (StepStatus::Failed, Some(FailureKind::Lost), 1));
    let text = detail(&ran);
    assert!(text.ends_with("the change is not in place."), "{text}");
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

fn port_of(app: &App, host_id: &str) -> u16 {
    let db = app.state.db.lock().unwrap();
    db.get_host(host_id).unwrap().ssh.unwrap().port
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ssh_port_moved_there_and_back_in_one_session_follows_hosts_both_times() {
    let (app, host_id, dir, fake) = real_host(replies()).await;
    let (first_port, moved) = (fake.port, fake.listen_again().await);
    let before = app.state.connection(&host_id).await.unwrap();
    let ssh = |port: u16| {
        let mut node = guarded("ssh", "security.ssh_hardening", &host_id);
        node.params
            .insert("port".into(), ParamValue::Int(port.into()));
        node
    };

    fake.knobs.lock().unwrap().checks = [10, 0].into();
    let ran = run(&app, ssh(moved)).await;
    assert_eq!(
        ran.end(),
        (StepStatus::Succeeded, None, 1),
        "{}",
        detail(&ran)
    );
    assert_eq!(port_of(&app, &host_id), moved);
    // The pool now holds the connection that proved the new port.
    let after = app.state.live(&host_id).unwrap();
    assert!(!Arc::ptr_eq(&before, &after));
    let path = app.state.paths.lock().unwrap().get(&host_id).unwrap().port;
    assert_eq!(path, moved);

    // Back again: a move from what Hosts names, not from an older connection.
    fake.knobs.lock().unwrap().checks = [10, 0].into();
    let ran = run(&app, ssh(first_port)).await;
    assert_eq!(
        ran.end(),
        (StepStatus::Succeeded, None, 1),
        "{}",
        detail(&ran)
    );
    assert_eq!(port_of(&app, &host_id), first_port);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}
