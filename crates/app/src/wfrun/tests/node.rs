//! Against the in-process SSH host: the sudo cache across runs (ADR-037),
//! node actions and node states (ADR-038), and script variants on a dnf
//! host (ADR-035).

use super::super::action::SYSTEMD_ACTION;
use super::super::sudo_cache::SUDO_IDLE;
use super::super::{
    workflow_execute, workflow_node_action, workflow_node_states, NodeActionRequest, RunEvent,
    RunMode, RunRequest, StepStatus,
};
use super::checked;
use super::fake_host::{Ends, Replies, FEDORA_FACTS, ROOMY, UBUNTU_FACTS};
use super::ssh::{live, redis, run_full, saved_redis, How};
use crate::sink::Sink;
use senvakara_adapters_ssh::{shell_quote, Secret};
use senvakara_workflow::{self as workflow, FailureKind, NodeAction, NodeState, Workflow};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn replies(sudo_accepts: bool, facts: &'static str, health: &'static str) -> Replies {
    Replies {
        sudo_accepts,
        // Up to date, so a step ends after its check (sudo checked first).
        check: Ends::Exit(0),
        apply: Ends::Exit(0),
        preflight: ROOMY,
        facts,
        health,
    }
}

fn plain(sudo: Option<&'static str>) -> How {
    How {
        cancel_when: None,
        dry_run: false,
        sudo,
        service_op: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_sudo_accepted_is_used_again_without_being_passed() {
    let (app, host_id, dir, fake) = live(replies(true, UBUNTU_FACTS, "")).await;
    let first = run_full(
        &app,
        Workflow::default(),
        redis(&host_id),
        plain(Some("pw-1")),
    )
    .await;
    assert_eq!(first.end().0, StepStatus::Succeeded);
    assert_eq!(app.state.sudo_cache.hosts(), std::slice::from_ref(&host_id));
    // The second run brings no password: the cached one is sent.
    let second = run_full(&app, Workflow::default(), redis(&host_id), plain(None)).await;
    assert_eq!(second.end().0, StepStatus::Succeeded);
    assert_eq!(fake.commands_with("-- true").len(), 2);
    assert!(!format!("{:?}", second.events).contains("pw-1"));
    assert!(!format!("{:?}", app.state.sudo_cache).contains("pw-1"));
    // Disconnecting the host drops it.
    app.state.disconnect(&host_id).await;
    assert!(app.state.sudo_cache.hosts().is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_sudo_rejects_is_dropped_from_the_cache() {
    let (app, host_id, dir, _fake) = live(replies(false, UBUNTU_FACTS, "")).await;
    app.state
        .sudo_cache
        .store(&host_id, &Secret::new("old".to_string()));
    let ran = run_full(&app, Workflow::default(), redis(&host_id), plain(None)).await;
    assert_eq!(
        ran.end(),
        (StepStatus::Failed, Some(FailureKind::SudoAuth), 1)
    );
    assert!(app.state.sudo_cache.hosts().is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cached_password_expires_after_fifteen_idle_minutes() {
    let (app, host_id, dir, fake) = live(replies(true, UBUNTU_FACTS, "")).await;
    let now = Arc::new(Mutex::new(Instant::now()));
    let read = now.clone();
    app.state
        .sudo_cache
        .set_clock(Arc::new(move || *read.lock().unwrap()));
    let first = run_full(
        &app,
        Workflow::default(),
        redis(&host_id),
        plain(Some("pw-1")),
    )
    .await;
    assert_eq!(first.end().0, StepStatus::Succeeded);
    *now.lock().unwrap() += SUDO_IDLE;
    let ran = run_full(&app, Workflow::default(), redis(&host_id), plain(None)).await;
    assert_eq!(
        ran.end(),
        (StepStatus::Failed, Some(FailureKind::SudoAuth), 1)
    );
    // Asked for again instead of sending anything.
    assert_eq!(fake.commands_with("-- true").len(), 1);
    let detail = ran.events.iter().rev().find_map(|e| match e {
        RunEvent::Step { detail, .. } => detail.clone(),
        _ => None,
    });
    assert_eq!(detail.as_deref(), Some("enter the sudo password for web-1"));
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

const NGINX_UP: &str =
    "SV_NODE 0\nSV_HEALTH running nginx is active and answers on port 80\nSV_DONE\n";

#[tokio::test(flavor = "multi_thread")]
async fn start_sends_exactly_the_fixed_script_with_the_unit_as_an_argument_under_sudo() {
    let (app, host_id, dir, fake) = live(replies(true, UBUNTU_FACTS, NGINX_UP)).await;
    let mut node = checked("web", "networking.nginx");
    node.target = workflow::Binding::Host {
        host_id: host_id.clone(),
    };
    node.needs_root = true;
    let how = How {
        service_op: Some(NodeAction::Start),
        ..plain(Some("pw-1"))
    };
    let ran = run_full(&app, Workflow::default(), node, how).await;
    assert_eq!(ran.end().0, StepStatus::Succeeded, "{:?}", ran.events);
    let commands = fake.seen.lock().unwrap().commands.clone();
    assert_eq!(commands.len(), 4, "{commands:?}");
    assert_eq!(commands[0], "bash -s");
    assert_eq!(commands[1], "sudo -k -S -p '' -- true");
    let pidfile = format!(
        "{}/.cache/senvakara/run-{}/web-0-action.pgid",
        super::fake_host::HOME,
        ran.ctx.run_id
    );
    let want: Vec<String> = [
        "sudo",
        "-k",
        "-S",
        "-p",
        "",
        "--",
        "setsid",
        "-w",
        "bash",
        "-c",
        SYSTEMD_ACTION,
        "sv-action",
        &pidfile,
        "start",
        "nginx",
    ]
    .iter()
    .map(|a| shell_quote(a))
    .collect();
    assert_eq!(commands[2], want.join(" "));
    // Then the health check waits for it to run, as the signed-in user.
    assert_eq!(commands[3], "bash -s");
    let batches = fake.seen.lock().unwrap().batches.clone();
    assert!(batches[1].contains("SV_HEALTH_WAIT=30"), "{}", batches[1]);
    assert!(fake.seen.lock().unwrap().uploads.is_empty());
    let detail = ran.events.iter().rev().find_map(|e| match e {
        RunEvent::Step { detail, .. } => detail.clone(),
        _ => None,
    });
    assert_eq!(
        detail.as_deref(),
        Some("started; Running: nginx is active and answers on port 80")
    );
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_without_a_confirmation_is_refused_before_anything_is_sent() {
    let (app, host_id, dir, fake) = live(replies(true, UBUNTU_FACTS, "")).await;
    let workflow_id = saved_redis(&app, &host_id);
    let sink: Sink<RunEvent> = Arc::new(|_| true);
    for action in [NodeAction::Stop, NodeAction::Restart] {
        let request = NodeActionRequest {
            workflow_id: workflow_id.clone(),
            node_id: "db".into(),
            action,
            confirmed: false,
            sudo: Some(Secret::new("pw".to_string())),
        };
        let error = workflow_node_action(&app, request, sink.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, senvakara_core::ErrorCode::Unauthorized);
        assert!(error.message.ends_with("needs your confirmation first."));
    }
    assert!(fake.seen.lock().unwrap().commands.is_empty());
    assert!(app
        .state
        .db
        .lock()
        .unwrap()
        .list_runs(10)
        .unwrap()
        .is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

const REDIS_UP: &str = "SV_NODE 0\nSV_HEALTH running Redis answers on port 6379\nSV_DONE\n";

#[tokio::test(flavor = "multi_thread")]
async fn node_states_ask_each_host_once_and_read_facts_in_the_same_exec() {
    let (app, host_id, dir, fake) = live(replies(true, UBUNTU_FACTS, REDIS_UP)).await;
    let workflow_id = saved_redis(&app, &host_id);
    let states = workflow_node_states(&app, workflow_id.clone(), host_id.clone(), true)
        .await
        .unwrap();
    assert_eq!(fake.seen.lock().unwrap().commands, ["bash -s"]);
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].node_id, "db");
    assert_eq!(states[0].state, NodeState::Running);
    assert!(states[0].checked_at.is_some());
    let stop = states[0]
        .actions
        .iter()
        .find(|a| a.action == NodeAction::Stop)
        .unwrap();
    assert!(stop.enabled && stop.confirm && stop.needs_root);
    // The facts came with it and are cached now: the next call sends only
    // the health batch, again once.
    let facts = crate::facts::cached(&app, &host_id).unwrap();
    assert_eq!(facts.os(), Some(("ubuntu", "24.04")));
    workflow_node_states(&app, workflow_id.clone(), host_id.clone(), true)
        .await
        .unwrap();
    let batches = fake.seen.lock().unwrap().batches.clone();
    assert_eq!(batches.len(), 2);
    assert!(batches[0].contains("SV_FACT") && !batches[1].contains("SV_FACT"));
    // Quoted once more inside the batch's `bash -c '...'`.
    assert!(batches[1].contains(r"export SV_HOST_PKG='\''apt'\''"));
    // Without a connection and without `live`, nothing is sent and the
    // last result stays.
    app.state.disconnect(&host_id).await;
    let before = fake.seen.lock().unwrap().commands.len();
    let states = workflow_node_states(&app, workflow_id, host_id, false)
        .await
        .unwrap();
    assert_eq!(fake.seen.lock().unwrap().commands.len(), before);
    assert_eq!(states[0].state, NodeState::Running);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsupported_module_shows_unsupported_on_a_fedora_host_before_any_run() {
    let (app, host_id, dir, fake) = live(replies(true, FEDORA_FACTS, "")).await;
    let workflow_id = saved_redis(&app, &host_id);
    let states = workflow_node_states(&app, workflow_id, host_id, true)
        .await
        .unwrap();
    assert_eq!(states[0].state, NodeState::Unsupported, "{states:?}");
    assert!(states[0].actions.iter().all(|a| !a.enabled));
    assert!(fake.seen.lock().unwrap().uploads.is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

/// A saved workflow whose custom script node "seed" has a base and a dnf
/// apply script and runs on `host_id`.
fn saved_variants(app: &crate::App, host_id: &str) -> String {
    let mut host = workflow::Node {
        id: "web".into(),
        module: "host.ssh".into(),
        ..Default::default()
    };
    host.binding = Some(workflow::Binding::Host {
        host_id: host_id.into(),
    });
    let mut seed = workflow::Node {
        id: "seed".into(),
        module: "automation.custom_script".into(),
        ..Default::default()
    };
    seed.scripts
        .insert("apply.sh".into(), "apt-get -y install jq\n".into());
    seed.scripts
        .insert("apply.dnf.sh".into(), "dnf -y install jq\n".into());
    let mut graph = Workflow {
        nodes: vec![host, seed],
        edges: vec![workflow::Edge {
            from: "seed".into(),
            to: "web".into(),
            kind: workflow::EdgeKind::Target,
            when: Default::default(),
        }],
        ..Workflow::default()
    };
    graph.permissions.shell = true;
    let db = app.state.db.lock().unwrap();
    crate::workflows::save(&db, None, "Variants".into(), &graph)
        .unwrap()
        .id
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dnf_host_runs_the_dnf_variant_and_the_run_records_it() {
    let (app, host_id, dir, fake) = live(replies(true, FEDORA_FACTS, "")).await;
    let workflow_id = saved_variants(&app, &host_id);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let sink: Sink<RunEvent> = Arc::new(move |e| tx.send(e).is_ok());
    let request = RunRequest {
        workflow_id,
        mode: RunMode::Full,
        sudo: None,
        sudo_by_host: Default::default(),
        serials: Default::default(),
        max_parallel_hosts: None,
    };
    let run_id = workflow_execute(&app, request, sink).await.unwrap();
    let done = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = rx.recv().await {
            if matches!(event, RunEvent::Done { .. }) {
                return event;
            }
        }
        panic!("the run ended without Done");
    })
    .await
    .unwrap();
    assert!(
        matches!(&done, RunEvent::Done { status, .. } if status.as_str() == "succeeded"),
        "{done:?}"
    );
    let written = fake.seen.lock().unwrap().written.clone();
    let (path, text) = written
        .iter()
        .find(|(p, _)| p.ends_with("/seed-1-apply.sh"))
        .expect("the apply script was uploaded");
    let text = String::from_utf8_lossy(text);
    assert!(text.ends_with("dnf -y install jq\n"), "{path}: {text}");
    assert!(text.contains("export SV_HOST_PKG='dnf'\n"));
    assert!(text.contains("export SV_HOST_OS_ID='fedora'\n"));
    let detail = app
        .state
        .db
        .lock()
        .unwrap()
        .get_run_detail(&run_id)
        .unwrap();
    assert_eq!(detail.steps[0].script_variant.as_deref(), Some("dnf"));
    assert_eq!(detail.steps[0].script_source.as_deref(), Some("override"));
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_confirmed_restart_is_one_recorded_action_run_with_the_typed_password() {
    let (app, host_id, dir, fake) = live(replies(true, UBUNTU_FACTS, REDIS_UP)).await;
    let workflow_id = saved_redis(&app, &host_id);
    // A stale cached password: the one typed for this action goes first.
    app.state
        .sudo_cache
        .store(&host_id, &Secret::new("stale".to_string()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let sink: Sink<RunEvent> = Arc::new(move |e| tx.send(e).is_ok());
    let request = NodeActionRequest {
        workflow_id,
        node_id: "db".into(),
        action: NodeAction::Restart,
        confirmed: true,
        sudo: Some(Secret::new("typed".to_string())),
    };
    let run_id = workflow_node_action(&app, request, sink).await.unwrap();
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = rx.recv().await {
            let done = matches!(event, RunEvent::Done { .. });
            events.push(event);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(events.last(), Some(RunEvent::Done { status, .. }) if status.as_str() == "succeeded"),
        "{events:?}"
    );
    let actions = fake.commands_with("sv-action");
    assert_eq!(actions.len(), 1, "{actions:?}");
    assert!(
        actions[0].ends_with(" restart redis-server"),
        "{}",
        actions[0]
    );
    assert!(!format!("{events:?}").contains("typed"));
    let detail = app
        .state
        .db
        .lock()
        .unwrap()
        .get_run_detail(&run_id)
        .unwrap();
    assert_eq!(detail.run.mode, "action");
    assert_eq!(detail.steps.len(), 1);
    assert_eq!(detail.steps[0].status, "succeeded");
    // The password sudo accepted replaced the stale one in the cache.
    assert_eq!(
        app.state.sudo_cache.get(&host_id).unwrap().as_str(),
        "typed"
    );
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}
