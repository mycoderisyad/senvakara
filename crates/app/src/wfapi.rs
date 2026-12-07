//! Workflow runs with typed events (ADR-036): the `App` methods of the run
//! engine that are new with it, preflight (WF-PROD-23) and the risk of a run
//! (WF-PROD-24). The older `workflow_run` and `workflow_remove`, which
//! report [`crate::FlowEvent`]s, are in `api/workflows.rs`; reading old runs
//! is in `wfhistory.rs`.

use crate::sink::Sink;
use crate::state::{db_err, CmdResult};
use crate::wfrun::{self, PreflightRequest, RunEvent, RunRequest};
use crate::workflows::catalog;
use crate::App;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::{load_graph, plan, run_risk, NodeRisk, PreflightReport, Risk};
use std::sync::Arc;

impl App {
    /// Run a saved workflow in the mode the request names; returns the run
    /// id. Typed step events, log lines and the final [`RunEvent::Done`] go to
    /// `sink`; [`App::flow_cancel`] stops it. A dry run runs only the
    /// read-only checks and carries a verdict in each finished step event.
    pub async fn workflow_execute(
        self: &Arc<Self>,
        request: RunRequest,
        sink: Sink<RunEvent>,
    ) -> CmdResult<String> {
        let app = self.clone();
        self.run(async move { wfrun::workflow_execute(&app, request, sink).await })
            .await
    }

    /// Checks a saved workflow before a run in `request.mode` without
    /// changing anything on a host: validation problems, each host reachable
    /// and signed in (connecting it), its system supported by every module
    /// that runs there, sudo there and the password accepted, free disk
    /// space, memory and ports already in use. Fails only when the workflow
    /// cannot be read; what would stop the run is a blocker in the report.
    pub async fn workflow_preflight(
        self: &Arc<Self>,
        request: PreflightRequest,
    ) -> CmdResult<PreflightReport> {
        let app = self.clone();
        self.run(async move { wfrun::workflow_preflight(&app, request).await })
            .await
    }

    /// The risk of applying every action of a saved workflow, for the run
    /// confirmation: the highest class and one note per action in run
    /// order. Fails with `InvalidInput` while the workflow has problems.
    pub fn workflow_risk(&self, workflow_id: &str) -> CmdResult<(Risk, Vec<NodeRisk>)> {
        let record = self
            .state
            .db
            .lock()
            .unwrap()
            .get_workflow(workflow_id)
            .map_err(|e| db_err("workflow", e))?;
        let invalid = |message: String| CoreError::new(ErrorCode::InvalidInput, message);
        let graph = load_graph(record.graph)
            .map_err(|e| invalid(format!("this workflow could not be read: {e}")))?;
        let plan = plan(&graph, catalog())
            .map_err(|problems| invalid(format!("{} problem(s) to fix first", problems.len())))?;
        Ok(run_risk(&plan, catalog()))
    }
}
