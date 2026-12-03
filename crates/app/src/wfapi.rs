//! Workflow runs with typed events (ADR-036): the `App` methods of the run
//! engine that are new with it. The older `workflow_run` and
//! `workflow_remove`, which report [`crate::FlowEvent`]s, stay in `lib.rs`.

use crate::sink::Sink;
use crate::state::CmdResult;
use crate::wfrun::{self, RunEvent, RunRequest};
use crate::App;
use std::sync::Arc;

impl App {
    /// Run a saved workflow in the mode the request names; returns the run
    /// id. Typed step events, log lines and the final [`RunEvent::Done`] go to
    /// `sink`; [`App::flow_cancel`] stops it. A dry run is refused with
    /// `UnsupportedCapability` until it exists.
    pub async fn workflow_execute(
        self: &Arc<Self>,
        request: RunRequest,
        sink: Sink<RunEvent>,
    ) -> CmdResult<String> {
        let app = self.clone();
        self.run(async move { wfrun::workflow_execute(&app, request, sink).await })
            .await
    }
}
