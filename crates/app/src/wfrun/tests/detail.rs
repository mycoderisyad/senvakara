//! Detail probes against the in-process SSH host (WF-PROD-33): the
//! user-level kinds ride in the one health batch per host, live or not, and
//! the root-only kinds run only through the on-demand call, once, with sudo.

use super::super::{workflow_node_detail_root, workflow_node_states, NodeDetailRequest};
use super::fake_host::{Ends, Replies, ROOMY, UBUNTU_FACTS};
use super::ssh::{live, saved_redis};
use senvakara_adapters_ssh::Secret;
use senvakara_core::ErrorCode;
use senvakara_workflow::{DetailKind, NodeState};

fn replies(sudo_accepts: bool) -> Replies {
    Replies {
        sudo_accepts,
        check: Ends::Exit(0),
        apply: Ends::Exit(0),
        preflight: ROOMY,
        facts: UBUNTU_FACTS,
        health: "SV_NODE 0\nSV_HEALTH running Redis answers on port 6379\nSV_DONE\n",
    }
}

/// What the host prints for the detail part of a batch: the host node
/// first (graph order), then the Redis node.
const DETAILS: &str = "SV_DETAILS 0
SV_DETAIL res load1=0.10 mem_total_kb=4000000 mem_avail_kb=2000000 disk_free_kb=10485760
SV_DETAILS 1
SV_DETAIL service unit=redis-server active=active sub=running restarts=0
SV_DETAIL db engine=redis version=7.0.15 ready=yes
SV_DETAIL journal line=smuggled
SV_DETAILS_END
";

#[tokio::test(flavor = "multi_thread")]
async fn details_ride_in_the_one_batch_per_host_and_never_carry_root_kinds() {
    let (app, host_id, dir, fake) = live(replies(true)).await;
    fake.print_on("SV_DETAILS_END", DETAILS);
    let workflow_id = saved_redis(&app, &host_id);
    let states = workflow_node_states(&app, workflow_id.clone(), host_id.clone(), true)
        .await
        .unwrap();
    assert_eq!(fake.seen.lock().unwrap().commands, ["bash -s"]);
    let batch = fake.seen.lock().unwrap().batches[0].clone();
    assert!(batch.contains("echo 'SV_DETAILS 1'"), "{batch}");
    assert!(!batch.contains("journalctl") && !batch.contains("SV_ROOT_OK"));
    let db = states.iter().find(|s| s.node_id == "db").unwrap();
    assert_eq!(db.state, NodeState::Running);
    assert_eq!(
        db.summary.as_deref(),
        Some("Redis 7.0.15 accepting connections")
    );
    // A journal line a host prints into the user batch is dropped.
    assert!(
        db.details.iter().all(|d| !d.kind.root_only()),
        "{:?}",
        db.details
    );
    let host = states.iter().find(|s| s.node_id == "web").unwrap();
    assert_eq!((host.state, host.checked_at), (NodeState::Unknown, None));
    assert!(host.actions.is_empty());
    assert_eq!(
        host.summary.as_deref(),
        Some("load 0.10, 1.9 GiB of 3.8 GiB memory free, 10 GiB disk free")
    );
    assert_eq!(host.details[0].kind, DetailKind::Res);

    // Watch-style: over the open connection, still one exec, still no root kind.
    workflow_node_states(&app, workflow_id.clone(), host_id.clone(), false)
        .await
        .unwrap();
    let batches = fake.seen.lock().unwrap().batches.clone();
    assert_eq!(batches.len(), 2);
    assert!(!batches[1].contains("journalctl") && batches[1].contains("SV_DETAILS 0"));

    // No connection and not live: nothing is sent, the details stay.
    app.state.disconnect(&host_id).await;
    let before = fake.seen.lock().unwrap().commands.len();
    let states = workflow_node_states(&app, workflow_id, host_id, false)
        .await
        .unwrap();
    assert_eq!(fake.seen.lock().unwrap().commands.len(), before);
    let db = states.iter().find(|s| s.node_id == "db").unwrap();
    assert!(db.summary.is_some());
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

fn request(workflow_id: &str, kinds: Vec<DetailKind>, sudo: Option<&str>) -> NodeDetailRequest {
    NodeDetailRequest {
        workflow_id: workflow_id.into(),
        node_id: "db".into(),
        kinds,
        sudo: sudo.map(|s| Secret::new(s.to_string())),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_journal_is_read_once_under_sudo_and_masked() {
    let (app, host_id, dir, fake) = live(replies(true)).await;
    fake.print_on(
        "SV_ROOT_OK",
        "SV_ROOT_OK\nSV_DETAIL journal line=auth%20with%20pw-typed-1\nSV_DETAIL journal line=ready\n",
    );
    let workflow_id = saved_redis(&app, &host_id);
    let view = workflow_node_detail_root(
        &app,
        request(&workflow_id, vec![DetailKind::Journal], Some("pw-typed-1")),
    )
    .await
    .unwrap();
    let commands = fake.seen.lock().unwrap().commands.clone();
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(
        commands[0].starts_with("sudo -k -S -p '' -- bash -c "),
        "{}",
        commands[0]
    );
    assert!(
        commands[0].ends_with(" sv-detail redis-server journal"),
        "{}",
        commands[0]
    );
    let lines: Vec<&str> = view.details[0]
        .rows
        .iter()
        .map(|r| r["line"].as_str())
        .collect();
    assert_eq!(lines, ["auth with [secret]", "ready"]);
    assert_eq!(view.summary.as_deref(), Some("2 recent journal lines"));
    // sudo accepted it, so it is cached for this host.
    assert_eq!(
        app.state.sudo_cache.get(&host_id).unwrap().as_str(),
        "pw-typed-1"
    );
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn root_details_are_refused_before_anything_is_sent_unless_asked_right() {
    let (app, host_id, dir, fake) = live(replies(false)).await;
    let workflow_id = saved_redis(&app, &host_id);
    let refused = [
        (
            vec![DetailKind::Service],
            Some("pw"),
            ErrorCode::InvalidInput,
        ),
        (vec![DetailKind::Fw], Some("pw"), ErrorCode::InvalidInput),
        (Vec::new(), Some("pw"), ErrorCode::InvalidInput),
        (vec![DetailKind::Journal], None, ErrorCode::Unauthorized),
    ];
    for (kinds, sudo, code) in refused {
        let error = workflow_node_detail_root(&app, request(&workflow_id, kinds.clone(), sudo))
            .await
            .unwrap_err();
        assert_eq!(error.code, code, "{kinds:?}: {error:?}");
    }
    assert!(fake.seen.lock().unwrap().commands.is_empty());
    // A password sudo refuses: said plainly, and not kept.
    app.state
        .sudo_cache
        .store(&host_id, &Secret::new("stale".to_string()));
    let error =
        workflow_node_detail_root(&app, request(&workflow_id, vec![DetailKind::Journal], None))
            .await
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthorized);
    assert_eq!(error.message, "web-1 did not accept the sudo password");
    assert!(app.state.sudo_cache.hosts().is_empty());
    assert_eq!(fake.seen.lock().unwrap().commands.len(), 1);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}
