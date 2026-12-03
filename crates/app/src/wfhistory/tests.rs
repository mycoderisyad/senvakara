use super::*;
use crate::wfrun::tests::{app_in, saved};
use senvakara_storage::{RunStart, StepOutcome};

fn temp_dir(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("sv-{tag}-{}", uuid::Uuid::new_v4()))
}

#[test]
fn a_log_is_read_in_chunks_that_never_split_a_character() {
    let dir = temp_dir("chunk");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("step-0.log");
    std::fs::write(&path, "aé€b\n").unwrap(); // 1 + 2 + 3 + 1 + 1 bytes
    let first = read_chunk(&path, 0, 2).unwrap();
    assert_eq!(
        (first.text.as_str(), first.next_offset, first.eof),
        ("a", 1, false)
    );
    let second = read_chunk(&path, first.next_offset, 4).unwrap();
    assert_eq!((second.text.as_str(), second.next_offset), ("é", 3));
    let rest = read_chunk(&path, second.next_offset, 100).unwrap();
    assert_eq!(
        (rest.text.as_str(), rest.next_offset, rest.eof),
        ("€b\n", 8, true)
    );
    let past = read_chunk(&path, 500, 10).unwrap();
    assert_eq!(
        (past.text.as_str(), past.next_offset, past.eof),
        ("", 8, true)
    );
    let missing = read_chunk(&dir.join("step-9.log"), 0, 10).unwrap();
    assert_eq!((missing.text.as_str(), missing.eof), ("", true));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_dry_run_reads_back_with_its_verdicts_and_log() {
    let dir = temp_dir("history");
    let app = app_in(&dir);
    let workflow_id = saved(&app, false);
    let run_id = {
        let mut db = app.state.db.lock().unwrap();
        let graph = db.get_workflow(&workflow_id).unwrap().graph;
        let summary = serde_json::json!({ "workflow": "Imported", "steps": 1 });
        let run_id = db
            .start_workflow_run(
                &RunStart {
                    workflow_id: &workflow_id,
                    mode: "dry_run",
                    parent_run_id: None,
                    summary: &summary,
                    graph_snapshot: Some(&graph),
                    graph_sha256: None,
                },
                &[("seed", "automation.custom_script")],
            )
            .unwrap();
        let result =
            serde_json::json!({ "detail": "would change: not seeded", "verdict": "will_change" });
        db.set_step(&run_id, 0, "succeeded", Some(&result)).unwrap();
        db.record_step_outcome(
            &run_id,
            0,
            &StepOutcome {
                attempt: 1,
                failure_kind: None,
                duration_ms: Some(1200),
                host_id: Some("host-1"),
                module_version: Some(1),
                script_variant: Some("base"),
                script_source: Some("override"),
                script_sha256: Some(&"a".repeat(64)),
            },
        )
        .unwrap();
        let done = serde_json::json!({ "result": "1 would change, 0 up to date", "seconds": 2, "steps": 1 });
        db.finish_run(&run_id, "succeeded", &done).unwrap();
        run_id
    };
    let logs = app.paths.data_dir.join("runs").join(&run_id);
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("step-0.log"), "not seeded\n").unwrap();

    let runs = app.workflow_runs(&workflow_id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].mode, "dry_run");
    assert_eq!(
        runs[0].message.as_deref(),
        Some("1 would change, 0 up to date")
    );
    assert_eq!((runs[0].seconds, runs[0].steps), (Some(2), Some(1)));

    let detail = app.workflow_run_detail(&run_id).unwrap();
    let step = &detail.steps[0];
    assert_eq!(step.name, "Seed data");
    assert_eq!(step.verdict, Some(DryVerdict::WillChange));
    assert_eq!(step.detail.as_deref(), Some("would change: not seeded"));
    assert_eq!((step.attempt, step.log_bytes), (1, Some(11)));
    assert_eq!(step.script_source.as_deref(), Some("override"));
    assert_eq!(step.host_id.as_deref(), Some("host-1"));

    let chunk = app
        .workflow_run_log(run_id.clone(), 0, 4, 1000)
        .await
        .unwrap();
    assert_eq!(
        (chunk.text.as_str(), chunk.next_offset, chunk.eof),
        ("seeded\n", 11, true)
    );
    let error = app
        .workflow_run_log(run_id.clone(), 7, 0, 10)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = app
        .workflow_run_log("../../etc".into(), 0, 0, 10)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(app.workflow_run_detail("run-missing").is_err());
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}
