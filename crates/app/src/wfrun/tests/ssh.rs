//! The real runner against an in-process SSH host (WF-PROD-08): what reaches
//! the host, and how each step ends, when sudo refuses, the channel drops,
//! the user cancels or the host refuses the connection.

use super::super::engine::{execute, Options};
use super::super::runner::LiveRunner;
use super::super::{
    workflow_preflight, DryVerdict, PreflightRequest, RunCtx, RunEvent, StepStatus,
};
use super::fake_host::{self, Ends, FakeHost, Replies, ROOMY, UBUNTU_FACTS};
use super::{app_in, checked};
use crate::App;
use senvakara_adapters_ssh::Secret;
use senvakara_storage::{HostUpsert, Protocol, SshAuth};
use senvakara_workflow::{
    self as workflow, FailureKind, Level, NodeAction, Plan, Retry, RunMode, Workflow,
};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// An app with one SSH host, `web-1`, on `port`.
pub(super) fn with_host(port: u16) -> (Arc<App>, String, PathBuf) {
    let dir = std::env::temp_dir().join(format!("sv-ssh-{}", uuid::Uuid::new_v4()));
    let app = app_in(&dir);
    let host = HostUpsert {
        display_name: "web-1".into(),
        os_family: "linux".into(),
        protocol: Protocol::Ssh,
        address: "127.0.0.1".into(),
        port,
        username: "tester".into(),
        auth: SshAuth::Agent,
        group_name: None,
        tags: Vec::new(),
        startup_snippet: None,
    };
    let id = {
        let mut db = app.state.db.lock().unwrap();
        let id = db.create_host(&host).unwrap().id;
        db.trust_host_key(&id, "SHA256:fake-host-key").unwrap();
        id
    };
    (app, id, dir)
}

pub(super) struct Ran {
    pub events: Vec<RunEvent>,
    pub took: Duration,
    pub message: String,
    pub ctx: Arc<RunCtx>,
}

impl Ran {
    /// The last step event: (status, failure kind, attempt).
    pub fn end(&self) -> (StepStatus, Option<FailureKind>, u8) {
        self.events
            .iter()
            .rev()
            .find_map(|e| match e {
                RunEvent::Step {
                    status,
                    failure_kind,
                    attempt,
                    ..
                } => Some((*status, *failure_kind, *attempt)),
                _ => None,
            })
            .expect("a step event")
    }

    fn attempts(&self) -> usize {
        let running = |e: &&RunEvent| matches!(e, RunEvent::Step { status, .. } if *status == StepStatus::Running);
        self.events.iter().filter(running).count()
    }
}

/// Runs `node` (with `graph` holding its scripts) as a one-step run through
/// the real runner and engine. `cancel_when` resolves when the run should
/// be cancelled.
async fn run_one(
    app: &Arc<App>,
    graph: Workflow,
    node: workflow::CheckedNode,
    cancel_when: Option<Arc<tokio::sync::Notify>>,
) -> Ran {
    run_as(app, graph, node, cancel_when, false).await
}

/// [`run_one`], as a dry run when `dry_run`.
async fn run_as(
    app: &Arc<App>,
    graph: Workflow,
    node: workflow::CheckedNode,
    cancel_when: Option<Arc<tokio::sync::Notify>>,
    dry_run: bool,
) -> Ran {
    let how = How {
        cancel_when,
        dry_run,
        sudo: Some("hunter2-sudo"),
        service_op: None,
    };
    run_full(app, graph, node, how).await
}

/// How a one-step test run goes.
pub(super) struct How {
    pub cancel_when: Option<Arc<tokio::sync::Notify>>,
    pub dry_run: bool,
    /// The run's sudo password for every host.
    pub sudo: Option<&'static str>,
    /// A node action instead of an apply.
    pub service_op: Option<NodeAction>,
}

/// Runs `node` as a one-step run through the real runner and engine.
pub(super) async fn run_full(
    app: &Arc<App>,
    graph: Workflow,
    node: workflow::CheckedNode,
    how: How,
) -> Ran {
    run_steps(app, graph, vec![node], how).await
}

/// Runs `steps` one after the other (each whatever the one before did)
/// through the real runner and engine.
pub(super) async fn run_steps(
    app: &Arc<App>,
    graph: Workflow,
    steps: Vec<workflow::CheckedNode>,
    how: How,
) -> Ran {
    let How {
        cancel_when,
        dry_run,
        sudo,
        service_op,
    } = how;
    let (tx, rx) = watch::channel(false);
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink_events = events.clone();
    let ctx = Arc::new(RunCtx {
        app: app.clone(),
        run_id: format!("run-{}", uuid::Uuid::new_v4()),
        workflow_id: "wf-test".into(),
        sink: Arc::new(move |e| {
            sink_events.lock().unwrap().push(e);
            true
        }),
        cancel: Arc::new(AtomicBool::new(false)),
        cancel_rx: rx.clone(),
        sudo: sudo.map(|s| Secret::new(s.to_string())),
        sudo_by_host: Default::default(),
        serials: Default::default(),
        graph,
        removing: None,
        service_op,
        dry_run,
        reuse_outputs: dry_run,
        scripts: Default::default(),
        masks: Mutex::new(Vec::new()),
    });
    let count = steps.len();
    let plan = Plan {
        steps,
        waits_for: (0..count)
            .map(|i| i.checked_sub(1).into_iter().collect())
            .collect(),
        incoming: (0..count)
            .map(|i| {
                i.checked_sub(1)
                    .map(|p| (p, workflow::When::Always))
                    .into_iter()
                    .collect()
            })
            .collect(),
    };
    let opts = Options {
        max_parallel_hosts: 1,
        titles: vec!["Step".into(); count],
        dry_run,
    };
    let mode = if dry_run {
        RunMode::DryRun
    } else {
        RunMode::Full
    };
    if let Some(signal) = cancel_when {
        tokio::spawn(async move {
            signal.notified().await;
            tx.send(true).ok();
            // Keep the switch alive until the run is over.
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
    }
    let started = Instant::now();
    let emitted = events.clone();
    let runner = Arc::new(LiveRunner::new(ctx.clone()));
    let emit = move |e| emitted.lock().unwrap().push(e);
    let (_, message) = execute(runner, &plan, &mode, opts, emit, rx).await;
    let events = std::mem::take(&mut *events.lock().unwrap());
    Ran {
        events,
        took: started.elapsed(),
        message,
        ctx,
    }
}

/// A Redis step on `host_id` that runs as root and opts in to retries, so
/// only the failure kind decides whether it is tried again.
pub(super) fn redis(host_id: &str) -> workflow::CheckedNode {
    let mut node = checked("db", "database.redis");
    node.target = workflow::Binding::Host {
        host_id: host_id.into(),
    };
    node.needs_root = true;
    node.retry = Some(Retry {
        max: 2,
        backoff_secs: 1,
    });
    node
}

pub(super) async fn live(replies: Replies) -> (Arc<App>, String, PathBuf, FakeHost) {
    let (app, host_id, dir) = with_host(22);
    let fake = fake_host::start(replies).await;
    app.state.insert_live(&host_id, fake.conn.clone());
    (app, host_id, dir, fake)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_sudo_password_fails_the_step_as_sudo_auth_and_sends_nothing_else() {
    let (app, host_id, dir, fake) = live(Replies {
        sudo_accepts: false,
        check: Ends::Exit(10),
        apply: Ends::Exit(0),
        preflight: ROOMY,
        facts: UBUNTU_FACTS,
        health: "",
    })
    .await;
    let ran = run_one(&app, Workflow::default(), redis(&host_id), None).await;
    assert_eq!(
        ran.end(),
        (StepStatus::Failed, Some(FailureKind::SudoAuth), 1)
    );
    let commands = fake.seen.lock().unwrap().commands.clone();
    assert_eq!(commands.len(), 2, "{commands:?}");
    // The facts probe (nothing cached yet), then the sudo check.
    assert_eq!(commands[0], "bash -s");
    assert_eq!(commands[1], "sudo -k -S -p '' -- true");
    // No script and no module file reached the host.
    assert!(fake.seen.lock().unwrap().uploads.is_empty());
    assert!(!format!("{:?}", ran.events).contains("hunter2-sudo"));
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_channel_lost_during_apply_ends_the_step_as_lost_and_it_is_not_retried() {
    let (app, host_id, dir, fake) = live(Replies {
        sudo_accepts: true,
        check: Ends::Exit(10),
        apply: Ends::Vanish,
        preflight: ROOMY,
        facts: UBUNTU_FACTS,
        health: "",
    })
    .await;
    let ran = run_one(&app, Workflow::default(), redis(&host_id), None).await;
    assert_eq!(ran.end(), (StepStatus::Failed, Some(FailureKind::Lost), 1));
    assert_eq!(ran.attempts(), 1);
    assert_eq!(fake.commands_with("-apply.sh").len(), 1);
    assert_eq!(fake.commands_with("-check.sh").len(), 1);
    assert!(fake.commands_with("sv-kill").is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_while_a_script_runs_kills_its_group_on_a_second_channel() {
    let (app, host_id, dir, fake) = live(Replies {
        sudo_accepts: true,
        check: Ends::Exit(10),
        apply: Ends::Hang,
        preflight: ROOMY,
        facts: UBUNTU_FACTS,
        health: "",
    })
    .await;
    let ran = run_one(
        &app,
        Workflow::default(),
        redis(&host_id),
        Some(fake.hanging.clone()),
    )
    .await;
    assert_eq!(
        ran.end(),
        (StepStatus::Cancelled, Some(FailureKind::Cancelled), 1)
    );
    let kills = fake.commands_with("sv-kill");
    assert_eq!(kills.len(), 1, "{kills:?}");
    // The kill runs as root like the script, and names its pid file.
    assert!(
        kills[0].starts_with("sudo -k -S -p '' -- bash -c "),
        "{}",
        kills[0]
    );
    assert!(kills[0].ends_with("-apply.pgid"), "{}", kills[0]);
    assert!(ran.took < Duration::from_secs(20), "{:?}", ran.took);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_refuses_the_connection_is_tried_three_times_in_all() {
    // Takes the sign-in apart at once: every attempt is refused.
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let accepted = Arc::new(Mutex::new(0usize));
    let counter = accepted.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = socket.accept().await {
            *counter.lock().unwrap() += 1;
            drop(stream);
        }
    });
    let (app, host_id, dir) = with_host(port);
    let mut node = checked("seed", "automation.custom_script");
    node.target = workflow::Binding::Host { host_id };
    let ran = run_one(&app, Workflow::default(), node, None).await;
    assert_eq!(
        ran.end(),
        (StepStatus::Failed, Some(FailureKind::Refused), 3)
    );
    assert_eq!(ran.attempts(), 3);
    // One sign-in try per attempt, after the 2 s and 8 s waits.
    assert!(*accepted.lock().unwrap() >= 3);
    assert!(ran.took >= Duration::from_secs(10), "{:?}", ran.took);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dry_run_sends_only_the_check_and_reports_what_it_found() {
    let (app, host_id, dir, fake) = live(Replies {
        sudo_accepts: true,
        check: Ends::Exit(10),
        apply: Ends::Exit(0),
        preflight: ROOMY,
        facts: UBUNTU_FACTS,
        health: "",
    })
    .await;
    let ran = run_as(&app, Workflow::default(), redis(&host_id), None, true).await;
    assert_eq!(ran.end(), (StepStatus::Succeeded, None, 1));
    let verdict = ran.events.iter().rev().find_map(|e| match e {
        RunEvent::Step { verdict, .. } => *verdict,
        _ => None,
    });
    assert_eq!(verdict, Some(DryVerdict::WillChange));
    assert_eq!(ran.message, "1 would change, 0 up to date");
    let commands = fake.seen.lock().unwrap().commands.clone();
    assert_eq!(commands.len(), 3, "{commands:?}");
    assert_eq!(commands[0], "bash -s");
    assert_eq!(commands[1], "sudo -k -S -p '' -- true");
    assert!(commands[2].contains("-check.sh"));
    // Only the check reached the host: no apply, guard, key or health.
    let uploads = fake.seen.lock().unwrap().uploads.clone();
    assert_eq!(uploads.len(), 1, "{uploads:?}");
    assert!(uploads[0].ends_with("/db-1-check.sh"), "{uploads:?}");
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

/// A saved workflow with one Redis node on `host_id`, every permission it
/// needs granted.
pub(super) fn saved_redis(app: &App, host_id: &str) -> String {
    let mut host = workflow::Node {
        id: "web".into(),
        module: "host.ssh".into(),
        ..Default::default()
    };
    host.binding = Some(workflow::Binding::Host {
        host_id: host_id.into(),
    });
    let db = workflow::Node {
        id: "db".into(),
        module: "database.redis".into(),
        ..Default::default()
    };
    let mut graph = Workflow {
        nodes: vec![host, db],
        edges: vec![workflow::Edge {
            from: "db".into(),
            to: "web".into(),
            kind: workflow::EdgeKind::Target,
            when: Default::default(),
        }],
        ..Workflow::default()
    };
    graph.permissions.root = true;
    graph.permissions.install = true;
    let db = app.state.db.lock().unwrap();
    crate::workflows::save(&db, None, "Cache".into(), &graph)
        .unwrap()
        .id
}

fn preflight(workflow_id: &str, sudo: Option<&str>) -> PreflightRequest {
    PreflightRequest {
        workflow_id: workflow_id.into(),
        mode: crate::wfrun::RunMode::Full,
        sudo: sudo.map(|s| Secret::new(s.to_string())),
        sudo_by_host: Default::default(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn preflight_of_a_healthy_host_reads_it_once_and_finds_nothing() {
    let (app, host_id, dir, fake) = live(Replies {
        sudo_accepts: true,
        check: Ends::Exit(0),
        apply: Ends::Exit(0),
        preflight: ROOMY,
        facts: UBUNTU_FACTS,
        health: "",
    })
    .await;
    let workflow_id = saved_redis(&app, &host_id);
    let report = workflow_preflight(&app, preflight(&workflow_id, Some("pw")))
        .await
        .unwrap();
    assert!(report.can_run, "{:?}", report.items);
    assert!(report.items.is_empty(), "{:?}", report.items);
    let commands = fake.seen.lock().unwrap().commands.clone();
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert!(commands[0].starts_with("bash -c "));
    assert_eq!(commands[1], "sudo -k -S -p '' -- true");
    assert!(fake.seen.lock().unwrap().uploads.is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

const FULL_DISK: &str = "SV_PF os ID=debian
SV_PF os VERSION_ID=12
SV_PF disk_free_kb 102400
SV_PF mem_total_kb 4000000
SV_PF sudo yes
SV_PF ss no
SV_PF end
";

#[tokio::test(flavor = "multi_thread")]
async fn preflight_blocks_on_a_full_disk_a_refused_password_and_a_missing_one() {
    let (app, host_id, dir, _fake) = live(Replies {
        sudo_accepts: false,
        check: Ends::Exit(0),
        apply: Ends::Exit(0),
        preflight: FULL_DISK,
        facts: UBUNTU_FACTS,
        health: "",
    })
    .await;
    let workflow_id = saved_redis(&app, &host_id);
    let report = workflow_preflight(&app, preflight(&workflow_id, Some("wrong")))
        .await
        .unwrap();
    assert!(!report.can_run);
    let codes: Vec<&str> = report.items.iter().map(|i| i.code).collect();
    assert_eq!(codes, ["disk_full", "sudo_rejected"], "{:?}", report.items);
    assert!(report.items[0]
        .message
        .starts_with("web-1 has only 100 MiB free"));
    let report = workflow_preflight(&app, preflight(&workflow_id, None))
        .await
        .unwrap();
    let codes: Vec<&str> = report.items.iter().map(|i| i.code).collect();
    assert_eq!(codes, ["sudo_password", "disk_full"]);
    assert_eq!(report.items[0].level, Level::Blocker);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}
