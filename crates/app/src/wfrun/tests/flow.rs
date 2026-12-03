//! Outputs and inputs between nodes on two in-process SSH hosts
//! (WF-PROD-34): `SV_OUT` captured, stored and masked, read by a node on the
//! other host as `SV_IN_*`, reused by a retry, and missing before anything
//! is sent.

use super::super::{workflow_execute, RunEvent, RunMode, RunRequest, StepStatus};
use super::fake_host::{self, Ends, FakeHost, Replies, ROOMY, UBUNTU_FACTS};
use super::ssh::with_host;
use crate::sink::Sink;
use crate::App;
use senvakara_adapters_ssh::Secret;
use senvakara_storage::{HostUpsert, Protocol, SshAuth};
use senvakara_workflow::{self as workflow, FailureKind, Workflow};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub(super) fn quiet() -> Replies {
    Replies {
        sudo_accepts: true,
        check: Ends::Exit(0),
        apply: Ends::Exit(0),
        preflight: ROOMY,
        facts: UBUNTU_FACTS,
        health: "",
    }
}

/// An app with two connected fake hosts, `web-1` and `web-2`.
pub(super) async fn two_hosts() -> (Arc<App>, [String; 2], PathBuf, [FakeHost; 2]) {
    let (app, first, dir) = with_host(22);
    let second = {
        let mut db = app.state.db.lock().unwrap();
        let host = HostUpsert {
            display_name: "web-2".into(),
            os_family: "linux".into(),
            protocol: Protocol::Ssh,
            address: "127.0.0.2".into(),
            port: 22,
            username: "tester".into(),
            auth: SshAuth::Agent,
            group_name: None,
            tags: Vec::new(),
            startup_snippet: None,
        };
        let id = db.create_host(&host).unwrap().id;
        db.trust_host_key(&id, "SHA256:fake-host-key-2").unwrap();
        id
    };
    let fakes = [
        fake_host::start(quiet()).await,
        fake_host::start(quiet()).await,
    ];
    app.state.insert_live(&first, fakes[0].conn.clone());
    app.state.insert_live(&second, fakes[1].conn.clone());
    (app, [first, second], dir, fakes)
}

pub(super) fn node(id: &str, module: &str) -> workflow::Node {
    workflow::Node {
        id: id.into(),
        module: module.into(),
        ..Default::default()
    }
}

pub(super) fn host_node(id: &str, host_id: &str) -> workflow::Node {
    let mut host = node(id, "host.ssh");
    host.binding = Some(workflow::Binding::Host {
        host_id: host_id.into(),
    });
    host
}

pub(super) fn edge(from: &str, to: &str, kind: workflow::EdgeKind) -> workflow::Edge {
    workflow::Edge {
        from: from.into(),
        to: to.into(),
        kind,
        when: Default::default(),
    }
}

pub(super) fn save(app: &App, graph: &Workflow) -> String {
    let db = app.state.db.lock().unwrap();
    crate::workflows::save(&db, None, "Flow".into(), graph)
        .unwrap()
        .id
}

/// Runs a saved workflow in `mode` and waits for its end.
pub(super) async fn run(
    app: &Arc<App>,
    workflow_id: &str,
    mode: RunMode,
    sudo: Option<&str>,
) -> (String, Vec<RunEvent>) {
    run_until(app, workflow_id, mode, sudo, |_| {}).await
}

/// [`run`], calling `started` with the run id once the run began.
pub(super) async fn run_until(
    app: &Arc<App>,
    workflow_id: &str,
    mode: RunMode,
    sudo: Option<&str>,
    started: impl FnOnce(&str),
) -> (String, Vec<RunEvent>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let sink: Sink<RunEvent> = Arc::new(move |e| tx.send(e).is_ok());
    let request = RunRequest {
        workflow_id: workflow_id.into(),
        mode,
        sudo: sudo.map(|s| Secret::new(s.to_string())),
        sudo_by_host: Default::default(),
        serials: Default::default(),
        max_parallel_hosts: None,
    };
    let run_id = workflow_execute(app, request, sink).await.unwrap();
    started(&run_id);
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(event) = rx.recv().await {
            let done = matches!(event, RunEvent::Done { .. });
            events.push(event);
            if done {
                return;
            }
        }
    })
    .await
    .expect("the run ended");
    (run_id, events)
}

/// The last step event of `node`: (status, failure kind, detail).
pub(super) fn step_end(
    events: &[RunEvent],
    node: &str,
) -> (StepStatus, Option<FailureKind>, String) {
    events
        .iter()
        .rev()
        .find_map(|e| match e {
            RunEvent::Step {
                node_id,
                status,
                failure_kind,
                detail,
                ..
            } if node_id == node => {
                Some((*status, *failure_kind, detail.clone().unwrap_or_default()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no step event of {node}: {events:?}"))
}

/// Node `a` (custom script) on host 1 and node `b` (custom script) on host
/// 2, `b` after `a`, with the input `key` of `b` reading `a.public_key`.
fn chained(hosts: &[String; 2], as_root: bool) -> Workflow {
    let mut a = node("a", "automation.custom_script");
    a.title = "Build".into();
    a.scripts.insert("apply.sh".into(), "echo build".into());
    if as_root {
        a.params.insert("as_root".into(), serde_json::json!(true));
    }
    let mut b = node("b", "automation.custom_script");
    b.scripts
        .insert("apply.sh".into(), "echo \"$SV_IN_KEY\"".into());
    b.inputs.insert("key".into(), "a.public_key".into());
    let mut graph = Workflow {
        nodes: vec![host_node("h1", &hosts[0]), host_node("h2", &hosts[1]), a, b],
        edges: vec![
            edge("a", "h1", workflow::EdgeKind::Target),
            edge("b", "h2", workflow::EdgeKind::Target),
            edge("a", "b", workflow::EdgeKind::After),
        ],
        ..Workflow::default()
    };
    graph.permissions.shell = true;
    graph.permissions.root = as_root;
    graph
}

/// The text of the newest apply script of `node` uploaded to `fake`.
fn apply_text(fake: &FakeHost, node: &str) -> String {
    let seen = fake.seen.lock().unwrap();
    let path = seen
        .uploads
        .iter()
        .rev()
        .find(|p| p.contains(&format!("/{node}-")) && p.ends_with("-apply.sh"))
        .cloned()
        .unwrap_or_else(|| panic!("no apply script of {node}: {:?}", seen.uploads));
    String::from_utf8_lossy(&seen.written[&path]).into_owned()
}

fn outputs(app: &App, run_id: &str) -> Vec<(String, String, String)> {
    let db = app.state.db.lock().unwrap();
    let rows = db.list_run_outputs(run_id).unwrap();
    rows.into_iter()
        .map(|o| (o.node_id, o.key, o.value))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_output_of_a_node_reaches_a_node_on_another_host() {
    let (app, hosts, dir, fakes) = two_hosts().await;
    fakes[0].print_on(
        "-apply.sh",
        "building\nSV_OUT public_key abc+/=\nSV_OUT Bad 1\nSV_OUT port 8080\n",
    );
    let id = save(&app, &chained(&hosts, false));
    let (run_id, events) = run(&app, &id, RunMode::Full, None).await;
    assert_eq!(
        step_end(&events, "b").0,
        StepStatus::Succeeded,
        "{events:?}"
    );
    assert_eq!(
        outputs(&app, &run_id),
        [
            ("a".into(), "port".into(), "8080".into()),
            ("a".into(), "public_key".into(), "abc+/=".into()),
        ]
    );
    let text = apply_text(&fakes[1], "b");
    assert!(text.contains("export SV_IN_KEY='abc+/='\n"), "{text}");
    let log: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            RunEvent::Log { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    // Shown as written, and the dropped line said once.
    assert!(
        log.iter().any(|l| l.ends_with("SV_OUT public_key abc+/=")),
        "{log:?}"
    );
    let dropped: Vec<&String> = log.iter().filter(|l| l.contains("not kept")).collect();
    assert_eq!(dropped.len(), 1, "{log:?}");
    let views = app.workflow_run_outputs(&run_id).unwrap();
    assert_eq!(views.len(), 2);
    let specs = app.workflow_node_outputs(&id, "a").unwrap();
    let keys: Vec<(&str, Option<&str>)> = specs
        .iter()
        .map(|s| (s.key.as_str(), s.last_value.as_deref()))
        .collect();
    assert_eq!(
        keys,
        [("port", Some("8080")), ("public_key", Some("abc+/="))]
    );
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_output_equal_to_a_secret_of_the_run_is_stored_masked() {
    let (app, hosts, dir, fakes) = two_hosts().await;
    fakes[0].print_on("-apply.sh", "SV_OUT public_key pw-secret-77\n");
    let id = save(&app, &chained(&hosts, true));
    let (run_id, events) = run(&app, &id, RunMode::Full, Some("pw-secret-77")).await;
    assert_eq!(
        step_end(&events, "a").0,
        StepStatus::Succeeded,
        "{events:?}"
    );
    assert_eq!(
        outputs(&app, &run_id),
        [("a".into(), "public_key".into(), "[secret]".into())]
    );
    assert!(!format!("{events:?}").contains("pw-secret-77"));
    assert!(apply_text(&fakes[1], "b").contains("export SV_IN_KEY='[secret]'\n"));
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_of_what_failed_reads_the_inputs_of_the_earlier_run() {
    let (app, hosts, dir, fakes) = two_hosts().await;
    fakes[0].print_on("-apply.sh", "SV_OUT public_key key-1\n");
    fakes[1].knobs.lock().unwrap().apply = Some(Ends::Exit(1));
    let id = save(&app, &chained(&hosts, false));
    let (first, events) = run(&app, &id, RunMode::Full, None).await;
    assert_eq!(step_end(&events, "b").0, StepStatus::Failed);
    fakes[1].knobs.lock().unwrap().apply = None;
    let (_, events) = run(&app, &id, RunMode::RetryFailed(first), None).await;
    assert_eq!(
        step_end(&events, "b").0,
        StepStatus::Succeeded,
        "{events:?}"
    );
    // `a` did not run again; `b` got the value `a` printed in the first run.
    assert_eq!(fakes[0].commands_with("-apply.sh").len(), 1);
    assert!(apply_text(&fakes[1], "b").contains("export SV_IN_KEY='key-1'\n"));
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_input_fails_before_anything_reaches_the_host() {
    let (app, hosts, dir, fakes) = two_hosts().await;
    let id = save(&app, &chained(&hosts, false));
    let (_, events) = run(&app, &id, RunMode::Only("b".into()), None).await;
    let (status, kind, detail) = step_end(&events, "b");
    assert_eq!(
        (status, kind),
        (StepStatus::Failed, Some(FailureKind::Precondition))
    );
    assert_eq!(
        detail,
        "the input key needs the value public_key from Build, which it did not print in this run or an earlier one"
    );
    assert!(fakes[1].seen.lock().unwrap().commands.is_empty());
    // In a full run where `a` prints nothing, `b` stops the same way.
    let (_, events) = run(&app, &id, RunMode::Full, None).await;
    let (_, kind, detail) = step_end(&events, "b");
    assert_eq!(kind, Some(FailureKind::Precondition));
    assert!(
        detail.ends_with("which it did not print in this run"),
        "{detail}"
    );
    assert!(fakes[1].commands_with("-apply.sh").is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}
