//! Outputs of workflow runs (WF-PROD-34): what each node printed as
//! `SV_OUT` in a run, and what a node offers to later nodes as inputs. The
//! values were masked before they were kept; none is a secret.

use crate::state::{db_err, CmdResult};
use crate::wfrun::health::saved_graph;
use crate::workflows::catalog;
use crate::App;
use senvakara_core::{CoreError, ErrorCode};
use serde::Serialize;

/// Runs searched for the newest outputs of a node.
const RECENT_RUNS: usize = 20;

/// One output a node printed in a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepOutputView {
    pub node_id: String,
    pub key: String,
    pub value: String,
}

/// One value a node offers to later nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputSpec {
    pub key: String,
    /// What the manifest says it is; empty for a key only seen in a run.
    pub summary: String,
    /// Its value in the newest run in which the node printed outputs.
    pub last_value: Option<String>,
}

impl App {
    /// Every output of a run, by node then key.
    pub fn workflow_run_outputs(&self, run_id: &str) -> CmdResult<Vec<StepOutputView>> {
        let db = self.state.db.lock().unwrap();
        let rows = db.list_run_outputs(run_id).map_err(|e| db_err("run", e))?;
        Ok(rows
            .into_iter()
            .map(|o| StepOutputView {
                node_id: o.node_id,
                key: o.key,
                value: o.value,
            })
            .collect())
    }

    /// What node `node_id` of a saved workflow offers as inputs of later
    /// nodes: the outputs its manifest declares, in their order, then the
    /// other keys it printed in the newest run that has outputs of it, by
    /// name; each with its value in that run.
    pub fn workflow_node_outputs(
        &self,
        workflow_id: &str,
        node_id: &str,
    ) -> CmdResult<Vec<OutputSpec>> {
        let graph = saved_graph(self, workflow_id)?;
        let node = graph.node(node_id).ok_or_else(|| {
            CoreError::new(ErrorCode::InvalidInput, "this node is not in the workflow")
        })?;
        let declared = catalog()
            .get(&node.module)
            .map(|m| m.manifest.outputs.clone())
            .unwrap_or_default();
        let db = self.state.db.lock().unwrap();
        let runs = db
            .list_workflow_runs(workflow_id, RECENT_RUNS)
            .map_err(|e| db_err("run", e))?;
        let last = runs
            .iter()
            .filter_map(|run| db.list_node_outputs(&run.id, node_id).ok())
            .find(|outputs| !outputs.is_empty())
            .unwrap_or_default();
        let value_of = |key: &str| last.iter().find(|o| o.key == key).map(|o| o.value.clone());
        let mut out: Vec<OutputSpec> = declared
            .iter()
            .map(|d| OutputSpec {
                key: d.name.clone(),
                summary: d.summary.clone(),
                last_value: value_of(&d.name),
            })
            .collect();
        for seen in &last {
            if !out.iter().any(|o| o.key == seen.key) {
                out.push(OutputSpec {
                    key: seen.key.clone(),
                    summary: String::new(),
                    last_value: Some(seen.value.clone()),
                });
            }
        }
        Ok(out)
    }
}
