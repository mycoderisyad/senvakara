use super::*;
use std::collections::BTreeMap;

/// A checked node of `module` on host `h`, as a plan holds it.
pub(crate) fn checked(id: &str, module: &str) -> senvakara_workflow::CheckedNode {
    senvakara_workflow::CheckedNode {
        id: id.into(),
        module: module.into(),
        target: Binding::Host {
            host_id: "h".into(),
        },
        params: BTreeMap::new(),
        needs_root: false,
        source: None,
        timeout_secs: None,
        retry: None,
        continue_on_error: false,
        inputs: BTreeMap::new(),
    }
}

/// An app on a database of its own under `dir`, with none of the
/// background work `App::start` begins.
pub(crate) fn app_in(dir: &std::path::Path) -> Arc<App> {
    let paths = crate::AppPaths::in_dir(dir);
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let state = crate::state::AppState::open(paths.db_path.clone()).unwrap();
    Arc::new(App {
        rt: tokio::runtime::Handle::current(),
        paths,
        events: tokio::sync::broadcast::channel(16).0,
        state,
        android: Default::default(),
        tools: Default::default(),
        terms: Default::default(),
        transfers: Default::default(),
        mirrors: Default::default(),
        monitor: Default::default(),
        desktops: Default::default(),
        flows: Default::default(),
        github: Default::default(),
    })
}

/// A saved workflow whose custom script node "seed" runs on a host; with
/// `imported`, its apply.sh came from an imported file and is unreviewed.
pub(crate) fn saved(app: &App, imported: bool) -> String {
    let mut host = workflow::Node {
        id: "web".into(),
        module: "host.ssh".into(),
        ..Default::default()
    };
    host.binding = Some(Binding::Host {
        host_id: "host-1".into(),
    });
    let mut seed = workflow::Node {
        id: "seed".into(),
        module: "automation.custom_script".into(),
        title: "Seed data".into(),
        ..Default::default()
    };
    seed.scripts.insert("apply.sh".into(), "echo seed".into());
    if imported {
        seed.unreviewed.insert("apply.sh".into());
    }
    let graph = Workflow {
        nodes: vec![host, seed],
        edges: vec![workflow::Edge {
            from: "seed".into(),
            to: "web".into(),
            kind: workflow::EdgeKind::Target,
            when: Default::default(),
        }],
        ..Workflow::default()
    };
    let db = app.state.db.lock().unwrap();
    crate::workflows::save(&db, None, "Imported".into(), &graph)
        .unwrap()
        .id
}

fn request(workflow_id: &str, mode: RunMode) -> RunRequest {
    RunRequest {
        workflow_id: workflow_id.into(),
        mode,
        sudo: Some(Secret::new("pw".to_string())),
        sudo_by_host: HashMap::new(),
        serials: HashMap::new(),
        max_parallel_hosts: None,
    }
}

const REFUSAL: &str =
    "Review the custom scripts of Seed data first: they came from an imported file.";

#[tokio::test(flavor = "multi_thread")]
async fn a_workflow_with_an_unreviewed_script_is_refused_before_any_run_is_recorded() {
    let dir = std::env::temp_dir().join(format!("sv-review-{}", uuid::Uuid::new_v4()));
    let app = app_in(&dir);
    let id = saved(&app, true);
    let modes = [
        RunMode::Full,
        RunMode::DryRun,
        RunMode::Only("seed".into()),
        RunMode::FromHere("seed".into()),
        RunMode::Frame(vec!["seed".into()]),
        RunMode::Selection(vec!["seed".into()]),
        RunMode::DryRunSteps(vec!["seed".into()]),
        RunMode::RetryFailed("run-1".into()),
    ];
    for mode in modes {
        let sink: Sink<RunEvent> = Arc::new(|_| true);
        let error = workflow_execute(&app, request(&id, mode.clone()), sink)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unauthorized, "{mode:?}");
        assert_eq!(error.message, REFUSAL, "{mode:?}");
    }
    let flow: Sink<FlowEvent> = Arc::new(|_| true);
    let full = WorkflowRunRequest {
        workflow_id: id.clone(),
        sudo: Some(Secret::new("pw".to_string())),
        serials: HashMap::new(),
    };
    let error = workflow_run(&app, full, flow.clone()).await.unwrap_err();
    assert_eq!(error.message, REFUSAL);
    let remove = WorkflowRemoveRequest {
        workflow_id: id.clone(),
        node_id: "seed".into(),
        sudo: Some(Secret::new("pw".to_string())),
    };
    let error = workflow_remove(&app, remove, flow).await.unwrap_err();
    assert_eq!(error.message, REFUSAL);
    assert_eq!(
        runner::connect_kind(error.code),
        workflow::FailureKind::Precondition
    );
    assert!(app
        .state
        .db
        .lock()
        .unwrap()
        .list_runs(100)
        .unwrap()
        .is_empty());
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_normal_workflow_is_not_held_back_by_the_review_rule() {
    let dir = std::env::temp_dir().join(format!("sv-review-{}", uuid::Uuid::new_v4()));
    let app = app_in(&dir);
    let id = saved(&app, false);
    // The graph lacks a permission, so the run stops at that problem and
    // nothing reaches a host.
    let sink: Sink<RunEvent> = Arc::new(|_| true);
    let error = workflow_execute(&app, request(&id, RunMode::DryRun), sink)
        .await
        .unwrap_err();
    assert_ne!(error.message, REFUSAL);
    assert!(
        !error.message.contains("Review the custom scripts"),
        "{error:?}"
    );
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn some_steps_run_or_are_checked_under_their_own_stored_mode_and_need_one_action() {
    let dir = std::env::temp_dir().join(format!("sv-mode-{}", uuid::Uuid::new_v4()));
    let app = app_in(&dir);
    let plan = Plan {
        steps: vec![
            checked("a", "automation.wait"),
            checked("b", "automation.wait"),
        ],
        waits_for: vec![Vec::new(); 2],
        incoming: vec![Vec::new(); 2],
    };
    let chosen = vec!["b".to_string(), "ghost".to_string()];
    let only_b = workflow::RunMode::Steps(BTreeSet::from(["b".to_string()]));
    for (mode, name, dry) in [
        (RunMode::Frame(chosen.clone()), "frame", false),
        (RunMode::Selection(chosen.clone()), "selection", false),
        (RunMode::DryRunSteps(chosen.clone()), "dry_steps", true),
    ] {
        let (stored, scheduled) = schedule(&app, "w", &mode, &plan).unwrap();
        assert_eq!((stored, &scheduled), (name, &only_b), "{mode:?}");
        assert_eq!(mode.dry(), dry, "{mode:?}");
    }
    assert!(RunMode::DryRun.dry() && !RunMode::Full.dry());
    let ghost = vec!["ghost".to_string()];
    let error = schedule(&app, "w", &RunMode::Selection(ghost.clone()), &plan).unwrap_err();
    assert!(error.message.contains("selected nodes"), "{error:?}");
    assert!(schedule(&app, "w", &RunMode::DryRunSteps(ghost), &plan).is_err());
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

mod copy;
mod detail;
pub(crate) mod fake_host;
mod flow;
mod guard;
mod node;
mod reconnect;
mod ssh;
