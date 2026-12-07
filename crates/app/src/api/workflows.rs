//! The `App` methods for workflows, the GitHub account, host postures, and the
//! older flows and recipes. The run engine's newer methods are in `wfapi.rs`.

use crate::{
    flow, github, posture, recipes, wfrun, workflow, workflows, App, CmdResult, FlowEvent,
    FlowSpec, FlutterInfo, GithubAccountView, GithubRepoChoice, GithubSignIn, GithubSignInPoll,
    PostureView, RecipeRecord, RecipeSave, RepoStatus, RunRecord, Secret, Sink, Workflow,
    WorkflowRemoveRequest, WorkflowRunRequest, WorkflowView,
};
use std::sync::Arc;

// --------------------------------------------------------------- workflows
impl App {
    /// Saved workflows of the Workflows canvas, by name.
    pub fn workflows_list(&self) -> CmdResult<Vec<WorkflowView>> {
        workflows::workflows_list(self)
    }

    /// Create (`id` = `None`) or replace a workflow. Drafts with problems
    /// are saved as drawn; [`workflow_problems`] lists what blocks a run.
    pub fn workflow_save(
        &self,
        id: Option<String>,
        name: String,
        graph: &Workflow,
    ) -> CmdResult<WorkflowView> {
        workflows::workflow_save(self, id, name, graph)
    }

    pub fn workflow_delete(&self, id: &str) -> CmdResult<()> {
        workflows::workflow_delete(self, id)
    }

    /// Run a saved workflow; returns the run id. Steps, log lines and the
    /// final [`FlowEvent::Done`] go to `sink`; [`App::flow_cancel`] stops it.
    pub async fn workflow_run(
        self: &Arc<Self>,
        request: WorkflowRunRequest,
        sink: Sink<FlowEvent>,
    ) -> CmdResult<String> {
        on_rt!(self, wfrun::workflow_run(request, sink))
    }

    /// Runs one installed node's `remove.sh` after the user confirmed it
    /// (ADR-033); returns the run id. Data stays on the host.
    pub async fn workflow_remove(
        self: &Arc<Self>,
        request: WorkflowRemoveRequest,
        sink: Sink<FlowEvent>,
    ) -> CmdResult<String> {
        on_rt!(self, wfrun::workflow_remove(request, sink))
    }

    /// Health of the service nodes of a saved workflow that run on
    /// `host_id`, as `(node id, health)`. One read-only exec as the
    /// signed-in user; only on a user's action, never polled.
    pub async fn workflow_health(
        self: &Arc<Self>,
        workflow_id: String,
        host_id: String,
    ) -> CmdResult<Vec<(String, workflow::Health)>> {
        on_rt!(
            self,
            wfrun::health::workflow_health(workflow_id, host_id, true)
        )
    }

    /// The same check for Watch (ADR-034): only over the host's open
    /// connection, never connecting; `HostOffline` when it is not connected.
    pub async fn workflow_health_live(
        self: &Arc<Self>,
        workflow_id: String,
        host_id: String,
    ) -> CmdResult<Vec<(String, workflow::Health)>> {
        on_rt!(
            self,
            wfrun::health::workflow_health(workflow_id, host_id, false)
        )
    }

    /// The newest commit of a GitHub repository node's branch and its newest
    /// GitHub Actions run (ADR-032), asked from this PC only when called:
    /// nothing is polled or cached here. Only that node's settings must check
    /// out, so a draft with other problems still shows its status.
    pub async fn workflow_repo_status(
        self: &Arc<Self>,
        workflow_id: String,
        node_id: String,
    ) -> CmdResult<RepoStatus> {
        on_rt!(self, github::workflow_repo_status(workflow_id, node_id))
    }

    /// Whether this build can sign in to GitHub (a GitHub App client ID is
    /// set). Without it the repository node needs a personal access token.
    pub fn github_signin_available(&self) -> bool {
        github::client_id().is_some()
    }

    /// Starts a GitHub sign-in through the device flow (ADR-032): the user
    /// enters the returned code at the returned page. The UI then calls
    /// [`App::github_signin_poll`] every `interval_secs`; nothing here waits
    /// or loops. Starting again drops a sign-in still waiting.
    pub async fn github_signin_start(self: &Arc<Self>) -> CmdResult<GithubSignIn> {
        let app = self.clone();
        self.blocking(move || github::signin_start(&app)).await
    }

    /// Asks GitHub once whether the user approved sign-in `id`; on approval
    /// the account is saved and returned.
    pub async fn github_signin_poll(self: &Arc<Self>, id: String) -> CmdResult<GithubSignInPoll> {
        let app = self.clone();
        self.blocking(move || github::signin_poll(&app, &id)).await
    }

    /// Drops sign-in `id` if it is still waiting. It may wait for a poll in
    /// flight, so it is async.
    pub async fn github_signin_cancel(self: &Arc<Self>, id: String) -> CmdResult<()> {
        let app = self.clone();
        self.blocking(move || {
            github::signin_cancel(&app, &id);
            Ok(())
        })
        .await
    }

    /// The signed-in GitHub account, read from the database only (no
    /// network); `None` when signed out.
    pub fn github_account(&self) -> CmdResult<Option<GithubAccountView>> {
        github::account_view(self)
    }

    /// Signs out of GitHub on this PC: deletes the saved tokens and the
    /// account. Revoking the authorization on GitHub is the user's step.
    pub async fn github_sign_out(self: &Arc<Self>) -> CmdResult<()> {
        let app = self.clone();
        self.blocking(move || github::sign_out(&app)).await
    }

    /// The repositories the signed-in account reaches through the GitHub
    /// App's installations, for a repository picker.
    pub async fn github_repositories(self: &Arc<Self>) -> CmdResult<Vec<GithubRepoChoice>> {
        let app = self.clone();
        self.blocking(move || github::repositories(&app)).await
    }

    /// Stores a secret setting in Credential Manager; returns the reference
    /// the graph keeps (ADR-033).
    pub async fn workflow_secret_put(self: &Arc<Self>, value: Secret) -> CmdResult<String> {
        let app = self.clone();
        self.blocking(move || wfrun::secrets::secret_put(&app.state, value.as_str()))
            .await
    }

    /// Deletes a secret setting that a node no longer uses.
    pub async fn workflow_secret_delete(self: &Arc<Self>, reference: String) -> CmdResult<()> {
        let app = self.clone();
        self.blocking(move || wfrun::secrets::secret_delete(&app.state, &reference))
            .await
    }

    /// The last security posture of every host that has one (plan WF §5).
    pub fn host_postures(&self) -> CmdResult<Vec<PostureView>> {
        posture::host_postures(self)
    }

    /// Runs the read-only security check on a host now (connecting when
    /// needed) and caches it. Only on a user's action, never polled.
    pub async fn host_posture_check(self: &Arc<Self>, host_id: String) -> CmdResult<PostureView> {
        on_rt!(self, posture::host_posture_check(host_id))
    }
}

// -------------------------------------------------------- flow and recipes
impl App {
    pub async fn flutter_info(self: &Arc<Self>, host_id: String) -> CmdResult<FlutterInfo> {
        on_rt!(self, flow::flutter_info(host_id))
    }

    /// Start a build → deploy run; returns the run id. Steps, log lines and
    /// the final [`FlowEvent::Done`] go to `sink`.
    pub async fn flow_start(
        self: &Arc<Self>,
        spec: FlowSpec,
        sink: Sink<FlowEvent>,
    ) -> CmdResult<String> {
        on_rt!(self, flow::flow_start(spec, sink))
    }

    /// Cancel a flow or recipe run.
    pub fn flow_cancel(&self, run_id: &str) {
        flow::flow_cancel(self, run_id)
    }

    /// The last 50 runs.
    pub fn flow_history(&self) -> CmdResult<Vec<RunRecord>> {
        flow::flow_history(self)
    }

    pub fn recipes_list(&self) -> CmdResult<Vec<RecipeRecord>> {
        recipes::recipes_list(self)
    }

    pub fn recipe_save(&self, input: RecipeSave) -> CmdResult<RecipeRecord> {
        recipes::recipe_save(self, input)
    }

    pub fn recipe_delete(&self, id: String) -> CmdResult<()> {
        recipes::recipe_delete(self, id)
    }

    /// Run a saved recipe against its target device; returns the run id.
    pub async fn recipe_run(
        self: &Arc<Self>,
        recipe_id: String,
        expected_serial: String,
        sink: Sink<FlowEvent>,
    ) -> CmdResult<String> {
        on_rt!(self, recipes::recipe_run(recipe_id, expected_serial, sink))
    }
}
