//! What a run writes besides its events: each step's record in
//! `workflow_steps`, the hash of the graph it ran, and the pruning of old
//! runs with their log folders (WF-PROD-06).

use super::{RunCtx, RunEvent, StepStatus};
use crate::logging;
use crate::workflows::catalog;
use crate::App;
use senvakara_storage::StepOutcome;
use senvakara_workflow::{Binding, Plan};
use sha2::{Digest, Sha256};

/// Runs kept per workflow, whatever their age (WF-PROD-06).
const KEEP_RUNS: usize = 200;
/// Runs younger than this many days are kept, however many there are.
const KEEP_DAYS: u32 = 90;

/// SHA-256 of a graph's JSON text, lowercase hex.
pub(super) fn graph_sha256(graph: &serde_json::Value) -> String {
    text_sha256(&graph.to_string())
}

/// SHA-256 of `text`, lowercase hex.
pub(super) fn text_sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What is stored about each step besides what its events carry.
pub(super) struct StepFacts {
    host_ids: Vec<Option<String>>,
    module_versions: Vec<Option<i64>>,
}

impl StepFacts {
    /// The host step `ordinal` runs on, if it runs on one.
    pub(super) fn host(&self, ordinal: usize) -> Option<&str> {
        self.host_ids.get(ordinal)?.as_deref()
    }

    pub(super) fn of(plan: &Plan) -> Self {
        Self {
            host_ids: plan
                .steps
                .iter()
                .map(|s| match &s.target {
                    Binding::Host { host_id } => Some(host_id.clone()),
                    Binding::LocalPc | Binding::Device { .. } => None,
                })
                .collect(),
            module_versions: plan
                .steps
                .iter()
                .map(|s| catalog().get(&s.module).map(|m| m.manifest.version.into()))
                .collect(),
        }
    }

    /// Writes a step event to `workflow_steps`. A step that ran gets its
    /// attempt, failure kind and timing once it ended.
    pub(super) fn record(&self, ctx: &RunCtx, event: &RunEvent) {
        let RunEvent::Step {
            ordinal,
            status,
            attempt,
            duration_ms,
            exit_code,
            changed,
            failure_kind,
            detail,
            verdict,
            ..
        } = event
        else {
            return;
        };
        let ordinal = *ordinal;
        let result = match (detail, verdict) {
            (None, None) => None,
            (detail, verdict) => {
                let mut result = serde_json::json!({});
                if let Some(d) = detail {
                    result["detail"] = serde_json::json!(d);
                }
                if let Some(v) = verdict {
                    result["verdict"] = serde_json::json!(v.as_str());
                }
                Some(result)
            }
        };
        let script = ctx.scripts.lock().unwrap().get(&ordinal).cloned();
        let db = ctx.app.state.db.lock().unwrap();
        let _ = db.set_step(&ctx.run_id, ordinal, status.as_str(), result.as_ref());
        let ended = matches!(
            status,
            StepStatus::Succeeded | StepStatus::Failed | StepStatus::Cancelled
        );
        if !ended || *attempt == 0 {
            return;
        }
        if *status == StepStatus::Succeeded || exit_code.is_some() {
            let _ = db.set_step_outcome(&ctx.run_id, ordinal, exit_code.map(i64::from), *changed);
        }
        let outcome = StepOutcome {
            attempt: u32::from(*attempt),
            failure_kind: failure_kind.map(|k| k.as_str()),
            duration_ms: duration_ms.and_then(|d| i64::try_from(d).ok()),
            host_id: self.host_ids.get(ordinal).and_then(|h| h.as_deref()),
            module_version: self.module_versions.get(ordinal).copied().flatten(),
            script_variant: script.as_ref().map(|s| s.variant.as_str()),
            script_source: script.as_ref().map(|s| s.source),
            script_sha256: script.as_ref().map(|s| s.sha256.as_str()),
        };
        if let Err(e) = db.record_step_outcome(&ctx.run_id, ordinal, &outcome) {
            logging::warn(&format!("record step {ordinal} of {}: {e}", ctx.run_id));
        }
    }
}

/// Whether `id` is safe as one folder name under `runs/`.
pub(crate) fn plain_name(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Deletes the runs retention no longer keeps, and their log folders.
pub(super) fn prune_runs(app: &App) {
    let gone = match app
        .state
        .db
        .lock()
        .unwrap()
        .prune_runs(KEEP_RUNS, KEEP_DAYS)
    {
        Ok(ids) => ids,
        Err(e) => {
            logging::warn(&format!("prune old runs: {e}"));
            return;
        }
    };
    let runs = app.paths.data_dir.join("runs");
    for id in gone.iter().filter(|id| plain_name(id)) {
        let dir = runs.join(id);
        if dir.is_dir() {
            if let Err(e) = std::fs::remove_dir_all(&dir) {
                logging::warn(&format!("remove the logs of run {id}: {e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wfrun::tests::checked;

    #[test]
    fn only_plain_run_ids_name_a_log_folder_to_delete() {
        assert!(plain_name("run-3f2a9b1c-0d4e-4f5a-8b6c-7d8e9f0a1b2c"));
        for bad in ["", "..", "run/../x", "run\\x", "C:", "a b", &"x".repeat(65)] {
            assert!(!plain_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_graph_hash_is_64_lowercase_hex_characters_and_follows_the_graph() {
        let a = graph_sha256(&serde_json::json!({ "nodes": [] }));
        let b = graph_sha256(&serde_json::json!({ "nodes": [1] }));
        assert_eq!(a.len(), 64);
        assert!(a
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
        assert_ne!(a, b);
        assert_eq!(a, graph_sha256(&serde_json::json!({ "nodes": [] })));
    }

    #[test]
    fn facts_name_the_host_and_module_version_of_each_step() {
        let mut phone = checked("p", "android.screenshot");
        phone.target = Binding::Device {
            route_id: "r1".into(),
        };
        let plan = Plan {
            steps: vec![checked("a", "database.redis"), phone],
            waits_for: vec![Vec::new(), Vec::new()],
            incoming: vec![Vec::new(), Vec::new()],
        };
        let facts = StepFacts::of(&plan);
        assert_eq!(facts.host_ids, [Some("h".to_string()), None]);
        let redis = catalog().get("database.redis").unwrap().manifest.version;
        assert_eq!(facts.module_versions[0], Some(i64::from(redis)));
    }
}
