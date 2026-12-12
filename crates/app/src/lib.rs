//! Senvakara's headless service layer: everything the app does, with no UI
//! toolkit in sight. A front end creates one [`App`], calls its methods and
//! renders what comes back.
//!
//! Rules of the boundary:
//! - Every background job is spawned on [`App::rt`]; callers need no runtime
//!   context of their own. `async` methods run their work on that runtime
//!   too, so they can be awaited from any executor (a UI event loop
//!   included) and never need `block_on`. The few sync methods only touch
//!   memory or the local database.
//! - A session (terminal, mirror, logcat, transfer, run) reports to the
//!   [`Sink`] it was started with, and its stream carries its own end event.
//!   A sink returns `false` when its viewer is gone, which stops the session.
//! - [`App::events`] only carries refresh hints ([`AppEvent`]); a receiver
//!   that lagged reloads its lists.
//! - Sinks and event receivers only queue: they are never called while an
//!   internal lock is held, and they must not call back into `App`
//!   synchronously.

pub mod agentbin;
pub mod android;
pub mod android_tools;
mod api;
pub mod crosshost;
pub mod desktop;
pub mod events;
mod facts;
pub mod files;
pub mod flow;
pub mod github;
pub mod hostcopy;
pub mod hosts;
pub mod instance;
pub mod keychain;
pub mod logging;
pub mod mirror;
pub mod monitor;
pub mod monitoring;
pub mod paths;
pub mod posture;
pub mod rdp;
pub mod rdpembed;
pub mod recipes;
pub mod shells;
pub mod sink;
pub mod state;
pub mod terminal;
mod wfapi;
mod wfhistory;
mod wfnode;
mod wfoutputs;
mod wfportable;
pub mod wfrun;
pub mod workflows;
pub mod workspaces;

pub use android::{AdbStatus, DeviceInfo, DeviceView, ShellResult, WatchStatus};
pub use desktop::{DesktopInfo, VncTarget};
pub use events::{AppEvent, LogcatEvent, MirrorEvent, TermEvent};
pub use facts::HostFactsView;
pub use files::{TransferEvent, TransferState};
pub use flow::{FlowEvent, FlowSpec, FlutterInfo};
pub use github::{
    repo_checks, repo_health, GithubAccountView, GithubRepoChoice, GithubSignIn, GithubSignInPoll,
    RepoChecks, RepoStatus,
};
pub use hosts::{HostKeyCheck, HostView, RdpView, SshView};
pub use instance::{single_instance, InstanceError, InstanceGuard};
pub use keychain::{KeyCreate, KeyImport, KeyUpdate, KeyView};
pub use mirror::MirrorStarted;
pub use paths::AppPaths;
pub use posture::PostureView;
pub use rdpembed::{
    CertInfo, RdpConnect, RdpEnd, RdpEvent, RdpFrame, RdpSession, RdpTrust, HELPER_EXE,
};
pub use shells::LocalShell;
pub use sink::Sink;
pub use state::{ActivePath, AppState, CmdResult};
pub use terminal::ShellRequest;
pub use wfhistory::{LogChunk, RunDetailView, RunStepView, RunSummary, MAX_LOG_CHUNK};
pub use wfnode::ResolvedScriptView;
pub use wfoutputs::{OutputSpec, StepOutputView};
pub use wfportable::{ExportedWorkflow, ImportedWorkflow, TemplateAdded};
pub use wfrun::{
    DryVerdict, NodeActionRequest, NodeDetailRequest, NodeDetailView, NodeStateView,
    PreflightRequest, RunEvent, RunMode, RunRequest, RunStatus, StepStatus, WorkflowRemoveRequest,
    WorkflowRunRequest,
};
pub use workflows::{catalog, workflow_problems, WorkflowView};

// Types of the lower layers that appear in this crate's API.
pub use senvakara_adapters_adb::sync::SyncEntry;
pub use senvakara_adapters_adb::wireless::MdnsService;
pub use senvakara_adapters_scrcpy::control::Input;
pub use senvakara_adapters_ssh::keys::is_encrypted_private_key;
pub use senvakara_adapters_ssh::sftp::{Listing, RemoteEntry};
pub use senvakara_adapters_ssh::{Secret, SshConnection};
pub use senvakara_core::{CoreError, ErrorCode};
pub use senvakara_monitor_core::procfs::Metrics;
pub use senvakara_storage::{
    DeviceRouteRecord, HostUpsert, KeyKind, PanelRecord, Protocol, RdpSecurity, RecipePermissions,
    RecipeRecord, RecipeSave, RecipeStep, RunRecord, SshAuth, StepRecord, VpnEndpoint,
    WorkspaceRecord, WorkspaceSave,
};
/// The workflow graph model, for front ends that edit graphs.
pub use senvakara_workflow as workflow;
pub use senvakara_workflow::{
    ActionSpec, Catalog, DetailKind, HostFacts, Level as PreflightLevel, NodeAction, NodeDetail,
    NodeRisk, NodeState, PreflightItem, PreflightReport, Problem as WorkflowProblem, Risk,
    RiskNote, ScriptSource, Variant, Workflow,
};

use anyhow::Context;
use std::future::Future;
use std::sync::Arc;
use tokio::runtime::Handle;
use tokio::sync::broadcast;

/// Refresh hints are tiny and rare; a receiver this far behind just reloads.
const EVENT_BUFFER: usize = 256;

/// The running application: database, connections and every live session.
pub struct App {
    /// Runtime every background job runs on.
    pub rt: Handle,
    pub paths: AppPaths,
    /// Refresh hints; see [`App::subscribe`].
    pub events: broadcast::Sender<AppEvent>,
    /// Database, credential store and the SSH connection pool.
    pub state: AppState,
    pub android: android::Android,
    pub tools: android_tools::AndroidTools,
    pub terms: terminal::Terminals,
    pub transfers: files::Transfers,
    pub mirrors: mirror::Mirrors,
    pub monitor: monitor::Monitor,
    pub desktops: desktop::Desktops,
    pub flows: flow::Flows,
    /// The GitHub sign-in waiting for the user and the account lock.
    pub github: github::Accounts,
}

impl App {
    /// Open the database, start logging, start watching the local ADB server
    /// and start the connection heartbeat. Does not take the single-instance
    /// lock: call [`single_instance`] first.
    pub fn start(paths: AppPaths, rt: Handle) -> anyhow::Result<Arc<App>> {
        logging::init(paths.log_dir.clone());
        std::fs::create_dir_all(&paths.data_dir)
            .with_context(|| format!("create {}", paths.data_dir.display()))?;
        let state = AppState::open(paths.db_path.clone())
            .with_context(|| format!("open {}", paths.db_path.display()))?;
        logging::info("app started");
        let (events, _) = broadcast::channel(EVENT_BUFFER);
        let app = Arc::new(App {
            rt,
            paths,
            events,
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
        });
        workflows::convert_recipes(&app);
        android::start_local(&app);
        monitor::spawn_heartbeat(&app);
        // Whatever opens a host (a terminal, Files, a desktop), its phones are
        // watched while it is connected, not only after Connect.
        let weak = Arc::downgrade(&app);
        app.state.set_on_connect(move |host_id| {
            let Some(app) = weak.upgrade() else { return };
            let Some(conn) = app.state.live(host_id) else {
                return;
            };
            let host_id = host_id.to_string();
            let task_app = app.clone();
            app.rt.spawn(async move {
                hosts::prepare_host(&task_app, &host_id, conn, false).await;
            });
        });
        Ok(app)
    }

    /// Receive refresh hints. On `RecvError::Lagged`, reload everything.
    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        self.events.subscribe()
    }

    /// Queue a refresh hint (nobody listening is fine).
    pub(crate) fn emit(&self, event: AppEvent) {
        let _ = self.events.send(event);
    }

    /// Run `work` on the app runtime and wait for it, from any executor.
    async fn run<T, F>(&self, work: F) -> CmdResult<T>
    where
        T: Send + 'static,
        F: Future<Output = CmdResult<T>> + Send + 'static,
    {
        match self.rt.spawn(work).await {
            Ok(result) => result,
            Err(e) => Err(CoreError::internal(format!("background task failed: {e}"))),
        }
    }
}

impl App {
    /// Run blocking `work` (credential store, key decryption, file reads) on
    /// the runtime's blocking pool and wait for it, from any executor.
    async fn blocking<T, F>(&self, work: F) -> CmdResult<T>
    where
        T: Send + 'static,
        F: FnOnce() -> CmdResult<T> + Send + 'static,
    {
        match self.rt.spawn_blocking(work).await {
            Ok(result) => result,
            Err(e) => Err(CoreError::internal(format!("background task failed: {e}"))),
        }
    }
}

fn background_failed(error: tokio::task::JoinError) -> CoreError {
    CoreError::internal(format!("background task failed: {error}"))
}
