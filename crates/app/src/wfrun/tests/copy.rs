//! The Copy files node between two in-process SSH hosts (WF-PROD-35): what
//! arrives, how a damaged copy, an existing destination and a cancel end,
//! and what a dry run reports.

use super::super::{DryVerdict, RunEvent, RunMode, StepStatus};
use super::fake_host::FakeHost;
use super::flow::{edge, host_node, node, run, run_until, save, step_end, two_hosts};
use senvakara_workflow::{self as workflow, FailureKind, Workflow};
use std::time::Duration;

/// Bytes that span several SFTP reads.
fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// A Copy files node on host 2 that copies `from_path` of host 1 into
/// `/srv/in`.
fn copy_graph(hosts: &[String; 2], from_path: &str, overwrite: bool) -> Workflow {
    let mut cp = node("cp", "automation.copy_files");
    cp.params
        .insert("from_host".into(), serde_json::json!("h1"));
    cp.params
        .insert("from_path".into(), serde_json::json!(from_path));
    cp.params
        .insert("dest_path".into(), serde_json::json!("/srv/in"));
    cp.params
        .insert("overwrite".into(), serde_json::json!(overwrite));
    Workflow {
        nodes: vec![host_node("h1", &hosts[0]), host_node("h2", &hosts[1]), cp],
        edges: vec![edge("cp", "h2", workflow::EdgeKind::Target)],
        ..Workflow::default()
    }
}

fn dest_ready(fake: &FakeHost) {
    fake.seen.lock().unwrap().dirs.insert("/srv/in".into());
    fake.seen.lock().unwrap().dirs.insert("/srv".into());
}

fn file_on(fake: &FakeHost, path: &str) -> Option<Vec<u8>> {
    fake.seen.lock().unwrap().files.get(path).cloned()
}

fn leftovers(fake: &FakeHost) -> Vec<String> {
    let seen = fake.seen.lock().unwrap();
    seen.files
        .keys()
        .filter(|p| p.starts_with("/srv/in/"))
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_arrives_with_the_same_sha256_on_both_hosts() {
    let (app, hosts, dir, fakes) = two_hosts().await;
    let bytes = payload(700 * 1024);
    fakes[0].put_file("/srv/out/app.tar", &bytes);
    dest_ready(&fakes[1]);
    let id = save(&app, &copy_graph(&hosts, "/srv/out/app.tar", false));
    let (run_id, events) = run(&app, &id, RunMode::Full, None).await;
    let (status, _, detail) = step_end(&events, "cp");
    assert_eq!(status, StepStatus::Succeeded, "{events:?}");
    assert!(detail.contains("SHA-256 matches"), "{detail}");
    assert_eq!(file_on(&fakes[1], "/srv/in/app.tar"), Some(bytes));
    // One checksum exec on each host, as the signed-in user.
    for fake in &fakes {
        let sums = fake.commands_with("sv-sum");
        assert_eq!(sums.len(), 1, "{sums:?}");
        assert!(sums[0].starts_with("bash -c "), "{}", sums[0]);
    }
    let outputs = app.workflow_run_outputs(&run_id).unwrap();
    assert_eq!(outputs[0].key, "path");
    assert_eq!(outputs[0].value, "/srv/in/app.tar");
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_small_tree_arrives_whole() {
    let (app, hosts, dir, fakes) = two_hosts().await;
    fakes[0].put_file("/srv/out/site/index.html", b"<h1>hi</h1>");
    fakes[0].put_file("/srv/out/site/css/a.css", &payload(300 * 1024));
    dest_ready(&fakes[1]);
    let id = save(&app, &copy_graph(&hosts, "/srv/out/site/", false));
    let (_, events) = run(&app, &id, RunMode::Full, None).await;
    let (status, _, detail) = step_end(&events, "cp");
    assert_eq!(status, StepStatus::Succeeded, "{events:?}");
    assert!(detail.starts_with("copied 2 file(s)"), "{detail}");
    assert_eq!(
        file_on(&fakes[1], "/srv/in/site/index.html").as_deref(),
        Some(&b"<h1>hi</h1>"[..])
    );
    assert_eq!(
        file_on(&fakes[1], "/srv/in/site/css/a.css"),
        Some(payload(300 * 1024))
    );
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_copy_is_found_and_removed() {
    let (app, hosts, dir, fakes) = two_hosts().await;
    fakes[0].put_file("/srv/out/app.tar", &payload(4096));
    dest_ready(&fakes[1]);
    fakes[1].knobs.lock().unwrap().corrupt_writes = true;
    let id = save(&app, &copy_graph(&hosts, "/srv/out/app.tar", false));
    let (_, events) = run(&app, &id, RunMode::Full, None).await;
    let (status, kind, detail) = step_end(&events, "cp");
    assert_eq!(
        (status, kind),
        (StepStatus::Failed, Some(FailureKind::Exit))
    );
    assert!(detail.contains("does not match the source"), "{detail}");
    assert!(
        leftovers(&fakes[1]).is_empty(),
        "{:?}",
        leftovers(&fakes[1])
    );
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_existing_destination_stops_the_node_before_anything_is_copied() {
    let (app, hosts, dir, fakes) = two_hosts().await;
    fakes[0].put_file("/srv/out/app.tar", &payload(4096));
    fakes[1].put_file("/srv/in/app.tar", b"keep me");
    let id = save(&app, &copy_graph(&hosts, "/srv/out/app.tar", false));
    let (_, events) = run(&app, &id, RunMode::Full, None).await;
    let (status, kind, detail) = step_end(&events, "cp");
    assert_eq!(
        (status, kind),
        (StepStatus::Failed, Some(FailureKind::Precondition))
    );
    assert!(detail.contains("already exists on web-2"), "{detail}");
    assert_eq!(
        file_on(&fakes[1], "/srv/in/app.tar").as_deref(),
        Some(&b"keep me"[..])
    );
    assert!(fakes[1].commands_with("sv-sum").is_empty());
    // With overwrite on, the copy replaces it.
    let id = save(&app, &copy_graph(&hosts, "/srv/out/app.tar", true));
    let (_, events) = run(&app, &id, RunMode::Full, None).await;
    assert_eq!(
        step_end(&events, "cp").0,
        StepStatus::Succeeded,
        "{events:?}"
    );
    assert_eq!(file_on(&fakes[1], "/srv/in/app.tar"), Some(payload(4096)));
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_during_the_transfer_leaves_no_partial_file() {
    let (app, hosts, dir, fakes) = two_hosts().await;
    fakes[0].put_file("/srv/out/big.bin", &payload(2 * 1024 * 1024));
    fakes[0].knobs.lock().unwrap().read_delay = Some(Duration::from_millis(300));
    dest_ready(&fakes[1]);
    let id = save(&app, &copy_graph(&hosts, "/srv/out/big.bin", false));
    let reading = fakes[0].hanging.clone();
    let canceller = app.clone();
    let (_, events) = run_until(&app, &id, RunMode::Full, None, move |run_id| {
        let run_id = run_id.to_string();
        tokio::spawn(async move {
            reading.notified().await;
            canceller.flow_cancel(&run_id);
        });
    })
    .await;
    let (status, kind, _) = step_end(&events, "cp");
    assert_eq!(
        (status, kind),
        (StepStatus::Cancelled, Some(FailureKind::Cancelled))
    );
    assert!(
        leftovers(&fakes[1]).is_empty(),
        "{:?}",
        leftovers(&fakes[1])
    );
    assert!(fakes[1].commands_with("sv-sum").is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

fn verdict(events: &[RunEvent]) -> (Option<DryVerdict>, String) {
    events
        .iter()
        .rev()
        .find_map(|e| match e {
            RunEvent::Step {
                node_id,
                verdict: Some(v),
                detail,
                ..
            } if node_id == "cp" => Some((Some(*v), detail.clone().unwrap_or_default())),
            _ => None,
        })
        .unwrap_or((None, String::new()))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dry_run_compares_without_writing() {
    let (app, hosts, dir, fakes) = two_hosts().await;
    let bytes = payload(9000);
    fakes[0].put_file("/srv/out/app.tar", &bytes);
    dest_ready(&fakes[1]);
    let id = save(&app, &copy_graph(&hosts, "/srv/out/app.tar", false));
    let (_, events) = run(&app, &id, RunMode::DryRun, None).await;
    assert_eq!(
        verdict(&events).0,
        Some(DryVerdict::WillChange),
        "{events:?}"
    );
    assert!(leftovers(&fakes[1]).is_empty());
    // The same bytes there: up to date, after one checksum on each host.
    fakes[1].put_file("/srv/in/app.tar", &bytes);
    let (_, events) = run(&app, &id, RunMode::DryRun, None).await;
    assert_eq!(verdict(&events).0, Some(DryVerdict::UpToDate), "{events:?}");
    assert_eq!(fakes[1].commands_with("sv-sum").len(), 1);
    // Same size, other bytes: will change.
    fakes[1].put_file("/srv/in/app.tar", &payload(9001)[1..]);
    let (_, events) = run(&app, &id, RunMode::DryRun, None).await;
    assert_eq!(
        verdict(&events).0,
        Some(DryVerdict::WillChange),
        "{events:?}"
    );
    // A source that cannot be read: unknown.
    let id = save(&app, &copy_graph(&hosts, "/srv/out/missing.tar", false));
    let (_, events) = run(&app, &id, RunMode::DryRun, None).await;
    let (found, detail) = verdict(&events);
    assert_eq!(found, Some(DryVerdict::Unknown), "{events:?}");
    assert!(detail.contains("cannot be read on web-1"), "{detail}");
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}
