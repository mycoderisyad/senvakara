use crate::{Db, RunStart, StepOutcome, MIGRATIONS};
use rusqlite::Connection;
use serde_json::json;

fn workflow(db: &Db) -> String {
    db.save_workflow(&crate::WorkflowSave {
        id: None,
        name: "x".into(),
        graph: json!({}),
    })
    .unwrap()
    .id
}

fn start<'a>(workflow_id: &'a str, summary: &'a serde_json::Value) -> RunStart<'a> {
    RunStart {
        workflow_id,
        mode: "full",
        parent_run_id: None,
        summary,
        graph_snapshot: None,
        graph_sha256: None,
    }
}

fn outcome() -> StepOutcome<'static> {
    StepOutcome {
        attempt: 1,
        failure_kind: None,
        duration_ms: None,
        host_id: None,
        module_version: None,
        script_variant: None,
        script_source: None,
        script_sha256: None,
    }
}

#[test]
fn upgrading_from_v8_keeps_runs_and_steps_with_the_defaults_filled() {
    let conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    for sql in &MIGRATIONS[..8] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", 8).unwrap();
    conn.execute_batch(
        "INSERT INTO workflows(id, name) VALUES('wf1','Baseline');
         INSERT INTO workflow_runs(id, workflow_id, status, summary_json)
             VALUES('run-old','wf1','failed','{\"target\":\"vps\"}');
         INSERT INTO workflow_steps(id, run_id, ordinal, action_kind, status, node_id, exit_code, changed)
             VALUES('s1','run-old',0,'ssh.harden','succeeded','n1',0,1),
                   ('s2','run-old',1,'ufw.setup','failed','n2',2,NULL);",
    )
    .unwrap();

    let db = Db::init(conn).unwrap();
    assert_eq!(db.schema_version().unwrap(), crate::MIGRATIONS.len() as u32);
    let detail = db.get_run_detail("run-old").unwrap();
    assert_eq!(detail.run.mode, "full");
    assert_eq!(detail.run.parent_run_id, None);
    assert_eq!(detail.run.graph_sha256, None);
    assert_eq!(detail.run.summary["target"], "vps");
    assert_eq!(detail.graph_snapshot, None);
    assert_eq!(detail.steps.len(), 2);
    let first = &detail.steps[0];
    assert_eq!(
        (first.node_id.as_deref(), first.exit_code, first.changed),
        (Some("n1"), Some(0), Some(true))
    );
    assert_eq!(first.attempt, 1);
    assert!(first.failure_kind.is_none() && first.script_sha256.is_none());
    assert_eq!(detail.steps[1].status, "failed");
    // The old reader still sees the upgraded run.
    assert_eq!(db.list_runs(5).unwrap()[0].steps.len(), 2);
    assert_eq!(db.list_workflow_runs("wf1", 5).unwrap().len(), 1);
}

#[test]
fn the_older_run_start_writes_mode_full() {
    let mut db = Db::open_in_memory().unwrap();
    let wf = workflow(&db);
    let id = db
        .create_workflow_run(&wf, &json!({}), &[("n1", "a.b")])
        .unwrap();
    assert_eq!(db.get_run_detail(&id).unwrap().run.mode, "full");
}

#[test]
fn a_run_keeps_its_mode_parent_snapshot_and_hash() {
    let mut db = Db::open_in_memory().unwrap();
    let wf = workflow(&db);
    let parent = db.start_workflow_run(&start(&wf, &json!({})), &[]).unwrap();
    let hash = "0f".repeat(32);
    let snapshot = json!({"nodes": [{"id": "n1", "secret_ref": "secret-1"}]});
    let child = db
        .start_workflow_run(
            &RunStart {
                mode: "retry",
                parent_run_id: Some(&parent),
                graph_snapshot: Some(&snapshot),
                graph_sha256: Some(&hash),
                ..start(&wf, &json!({"why": "again"}))
            },
            &[("n1", "a.b"), ("n2", "c.d")],
        )
        .unwrap();
    let detail = db.get_run_detail(&child).unwrap();
    assert_eq!(detail.run.mode, "retry");
    assert_eq!(detail.run.parent_run_id.as_deref(), Some(parent.as_str()));
    assert_eq!(detail.run.graph_sha256.as_deref(), Some(hash.as_str()));
    assert_eq!(detail.graph_snapshot, Some(snapshot));
    assert_eq!(detail.steps.len(), 2);
    assert!(detail.steps.iter().all(|s| s.status == "pending"));
    // Newest first, limited.
    let runs = db.list_workflow_runs(&wf, 1).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, child);
    assert_eq!(db.list_workflow_runs(&wf, 10).unwrap().len(), 2);
    assert!(db.list_workflow_runs("wf-other", 10).unwrap().is_empty());
}

#[test]
fn a_run_refuses_an_unknown_mode_a_bad_hash_and_an_unknown_parent() {
    let mut db = Db::open_in_memory().unwrap();
    let wf = workflow(&db);
    let summary = json!({});
    let bad_mode = RunStart {
        mode: "turbo",
        ..start(&wf, &summary)
    };
    assert!(db.start_workflow_run(&bad_mode, &[]).is_err());
    let bad_hash = RunStart {
        graph_sha256: Some("abc"),
        ..start(&wf, &summary)
    };
    assert!(db.start_workflow_run(&bad_hash, &[]).is_err());
    let bad_parent = RunStart {
        parent_run_id: Some("run-missing"),
        ..start(&wf, &summary)
    };
    assert!(db.start_workflow_run(&bad_parent, &[]).is_err());
    assert!(db.list_workflow_runs(&wf, 10).unwrap().is_empty());
}

#[test]
fn a_step_records_its_outcome_without_touching_status_or_exit_code() {
    let mut db = Db::open_in_memory().unwrap();
    let wf = workflow(&db);
    let id = db
        .start_workflow_run(&start(&wf, &json!({})), &[("n1", "a.b"), ("n2", "c.d")])
        .unwrap();
    db.set_step(&id, 0, "failed", Some(&json!({"error": "boom"})))
        .unwrap();
    db.set_step_outcome(&id, 0, Some(7), Some(false)).unwrap();
    let hash = "ab".repeat(32);
    db.record_step_outcome(
        &id,
        0,
        &StepOutcome {
            attempt: 3,
            failure_kind: Some("exit"),
            duration_ms: Some(1500),
            host_id: Some("host-1"),
            module_version: Some(2),
            script_variant: Some("dnf"),
            script_source: Some("override"),
            script_sha256: Some(&hash),
        },
    )
    .unwrap();
    let step = &db.get_run_detail(&id).unwrap().steps[0];
    assert_eq!((step.status.as_str(), step.exit_code), ("failed", Some(7)));
    assert_eq!(step.result["error"], "boom");
    assert_eq!((step.attempt, step.duration_ms), (3, Some(1500)));
    assert_eq!(step.failure_kind.as_deref(), Some("exit"));
    assert_eq!(step.host_id.as_deref(), Some("host-1"));
    assert_eq!(step.module_version, Some(2));
    assert_eq!(step.script_variant.as_deref(), Some("dnf"));
    assert_eq!(step.script_source.as_deref(), Some("override"));
    assert_eq!(step.script_sha256.as_deref(), Some(hash.as_str()));
}

#[test]
fn a_step_outcome_refuses_unknown_values_and_missing_steps() {
    let mut db = Db::open_in_memory().unwrap();
    let wf = workflow(&db);
    let id = db
        .start_workflow_run(&start(&wf, &json!({})), &[("n1", "a.b")])
        .unwrap();
    db.record_step_outcome(&id, 0, &outcome()).unwrap();
    assert!(db.record_step_outcome(&id, 5, &outcome()).is_err());
    assert!(db
        .record_step_outcome("run-missing", 0, &outcome())
        .is_err());
    let zero = StepOutcome {
        attempt: 0,
        ..outcome()
    };
    assert!(db.record_step_outcome(&id, 0, &zero).is_err());
    let variant = StepOutcome {
        script_variant: Some("zypper"),
        ..outcome()
    };
    assert!(db.record_step_outcome(&id, 0, &variant).is_err());
    let source = StepOutcome {
        script_source: Some("downloaded"),
        ..outcome()
    };
    assert!(db.record_step_outcome(&id, 0, &source).is_err());
    let hash = StepOutcome {
        script_sha256: Some("xyz"),
        ..outcome()
    };
    assert!(db.record_step_outcome(&id, 0, &hash).is_err());
}

#[test]
fn a_retry_asks_for_the_failed_and_the_succeeded_nodes_of_a_run() {
    let mut db = Db::open_in_memory().unwrap();
    let wf = workflow(&db);
    let id = db
        .start_workflow_run(
            &start(&wf, &json!({})),
            &[("n1", "a.b"), ("n2", "a.b"), ("n3", "a.b"), ("n4", "a.b")],
        )
        .unwrap();
    db.set_step(&id, 0, "succeeded", None).unwrap();
    db.set_step(&id, 1, "failed", None).unwrap();
    db.set_step(&id, 2, "succeeded", None).unwrap();
    db.finish_run(&id, "failed", &json!({})).unwrap();
    assert_eq!(db.failed_node_ids(&id).unwrap(), ["n2"]);
    assert_eq!(db.succeeded_node_ids(&id).unwrap(), ["n1", "n3"]);
    assert!(db.failed_node_ids("run-missing").unwrap().is_empty());
}

#[test]
fn an_unknown_run_has_no_detail() {
    let db = Db::open_in_memory().unwrap();
    assert!(db.get_run_detail("run-missing").is_err());
}
