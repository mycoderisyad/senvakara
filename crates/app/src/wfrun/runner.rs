//! The seam between the run engine and the machines (ADR-036): a
//! [`NodeRunner`] carries out one attempt of one step and says how it ended.
//! [`LiveRunner`] is the real one: it sends each step to the part that runs
//! it (scripts over SSH, recipe steps on a phone, a GitHub call, a wait),
//! exactly as the serial engine did. Tests use a scripted fake.

use super::event::{DryVerdict, RunEvent};
use super::outputs::Capture;
use super::remote::{self, Hosts};
use super::{copy, device, github, outputs, remove, secrets, Outcome, RunCtx, ScriptFacts};
use crate::state::CmdResult;
use crate::workflows::catalog;
use senvakara_core::ErrorCode;
use senvakara_workflow::{CheckedNode, Collected, Executor, FailureKind, ParamValue, COPY_FILES};
use std::future::Future;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// One attempt of one step.
#[derive(Debug, Clone)]
pub(crate) struct StepRequest {
    /// Position of the step in the plan.
    pub ordinal: usize,
    pub node: CheckedNode,
    /// From 1.
    pub attempt: u8,
}

/// Why an attempt did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub kind: FailureKind,
    /// A redacted sentence or fragment, shown as the step's detail.
    pub message: String,
    pub exit_code: Option<i32>,
}

impl Failure {
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            exit_code: None,
        }
    }

    /// A script that ran and exited with `code`.
    pub fn exit(code: u32, message: impl Into<String>) -> Self {
        Self {
            kind: FailureKind::Exit,
            message: message.into(),
            exit_code: i32::try_from(code).ok(),
        }
    }
}

pub(crate) type StepResult = Result<Outcome, Failure>;

/// Carries out steps on the machines. One runner serves one run.
pub(crate) trait NodeRunner: Send + Sync {
    /// Runs one attempt. The engine never runs two steps of one machine at
    /// once.
    fn run(&self, req: StepRequest) -> impl Future<Output = StepResult> + Send;
    /// Removes what the run left on the machines; called once at the end.
    fn clean_up(&self) -> impl Future<Output = ()> + Send;
}

/// Gives an error from a part that does not know about steps its failure
/// kind, at the place where that kind is known.
pub(crate) trait FailAs<T> {
    fn fail_as(self, kind: FailureKind) -> Result<T, Failure>;
}

impl<T> FailAs<T> for CmdResult<T> {
    fn fail_as(self, kind: FailureKind) -> Result<T, Failure> {
        self.map_err(|e| Failure::new(kind, e.message))
    }
}

/// The run as one attempt of one step sees it: log lines carry the step,
/// and the step knows whether one of its scripts has started on the host.
/// Everything else of [`RunCtx`] is reached through it.
pub(crate) struct StepCtx<'a> {
    run: &'a RunCtx,
    pub ordinal: usize,
    node_id: &'a str,
    started: AtomicBool,
    /// `SV_OUT` lines of this attempt's scripts (WF-PROD-34).
    capture: Mutex<Capture>,
}

impl<'a> StepCtx<'a> {
    pub fn new(run: &'a RunCtx, ordinal: usize, node_id: &'a str) -> Self {
        Self {
            run,
            ordinal,
            node_id,
            started: AtomicBool::new(false),
            capture: Mutex::default(),
        }
    }

    /// Whether this step's output is read for `SV_OUT` lines: only in a
    /// real apply, never in a dry run, a node action or a Remove.
    pub fn captures(&self) -> bool {
        !self.run.dry_run && self.run.service_op.is_none() && self.run.removing.is_none()
    }

    /// Takes a chunk of a script's standard output.
    pub fn capture_stdout(&self, bytes: &[u8]) {
        if self.captures() {
            self.capture.lock().unwrap().push(bytes);
        }
    }

    /// Ends the last line of a script that just ended.
    pub fn capture_end(&self) {
        self.capture.lock().unwrap().end_line();
    }

    /// Takes an output line the engine itself makes (a built-in node).
    pub fn capture_line(&self, line: &str) {
        if self.captures() {
            self.capture.lock().unwrap().line(line);
        }
    }

    /// The outputs collected so far.
    pub fn take_outputs(&self) -> Collected {
        self.capture.lock().unwrap().take()
    }

    pub fn node_id(&self) -> &str {
        self.node_id
    }

    /// A line for the run tab about this step, masked.
    pub fn log(&self, text: impl Into<String>) {
        let text = secrets::apply_masks(&text.into(), &self.run.masks());
        (self.run.sink)(RunEvent::Log {
            ordinal: Some(self.ordinal),
            node_id: Some(self.node_id.to_string()),
            text,
        });
    }

    /// Notes the script this step sent, for `workflow_steps`: the apply or
    /// remove script once one ran, else the last check.
    pub fn note_script(&self, facts: ScriptFacts) {
        let mut scripts = self.run.scripts.lock().unwrap();
        let decided = scripts
            .get(&self.ordinal)
            .is_some_and(|f| f.file == "apply.sh" || f.file == "remove.sh");
        if !decided || facts.file != "check.sh" {
            scripts.insert(self.ordinal, facts);
        }
    }

    /// Notes that a script of this step was started on the host.
    pub fn mark_started(&self) {
        self.started.store(true, Ordering::Relaxed);
    }

    /// The kind of a failure to reach the host (connection, SFTP, a channel
    /// that would not open): `Refused` while nothing of this step has run on
    /// the host, so trying again is safe; `Lost` once a script has started,
    /// because its effect is then unknown (ADR-036).
    pub fn transport_kind(&self) -> FailureKind {
        transport_kind(self.started.load(Ordering::Relaxed))
    }
}

fn transport_kind(script_started: bool) -> FailureKind {
    if script_started {
        FailureKind::Lost
    } else {
        FailureKind::Refused
    }
}

// Lets the step functions keep reading `ctx.app`, `ctx.sudo`, `ctx.graph`
// as they did with `&RunCtx`, while `log` above tags lines with the step.
impl Deref for StepCtx<'_> {
    type Target = RunCtx;

    fn deref(&self) -> &RunCtx {
        self.run
    }
}

/// The kind of a failure to open a connection to a host: a sign-in or
/// host-key problem needs the user and is never retried (a retry would only
/// add failed sign-ins); anything else is the host not answering.
pub(crate) fn connect_kind(code: ErrorCode) -> FailureKind {
    match code {
        ErrorCode::Unauthenticated
        | ErrorCode::Unauthorized
        | ErrorCode::Conflict
        | ErrorCode::InvalidInput
        | ErrorCode::UnsupportedCapability => FailureKind::Precondition,
        ErrorCode::Cancelled => FailureKind::Cancelled,
        _ => FailureKind::Refused,
    }
}

/// The kind of a failure of a GitHub call from this PC.
pub(crate) fn github_kind(code: ErrorCode) -> FailureKind {
    match code {
        ErrorCode::HostOffline | ErrorCode::Timeout => FailureKind::Refused,
        ErrorCode::Cancelled => FailureKind::Cancelled,
        _ => FailureKind::Precondition,
    }
}

/// The kind of a failure to reach a phone through its route.
pub(crate) fn device_kind(code: ErrorCode) -> FailureKind {
    match code {
        ErrorCode::HostOffline | ErrorCode::DeviceOffline | ErrorCode::Timeout => {
            FailureKind::Refused
        }
        ErrorCode::Cancelled => FailureKind::Cancelled,
        _ => FailureKind::Precondition,
    }
}

/// Which part of the engine carries out a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Remove,
    Remote,
    Device,
    Wait,
    Github,
    Unsupported,
}

/// The part that carries out a step of `executor`; `removing` is a Remove.
fn route(executor: Option<Executor>, removing: bool) -> Route {
    match executor {
        Some(Executor::SshScript) if removing => Route::Remove,
        Some(Executor::SshScript) => Route::Remote,
        Some(Executor::Adb | Executor::LocalFlutter) => Route::Device,
        Some(Executor::Builtin) => Route::Wait,
        // It refuses a Remove itself, with a sentence.
        Some(Executor::Github) => Route::Github,
        Some(Executor::Anchor) | None => Route::Unsupported,
    }
}

/// Runs steps for real: SSH hosts, phones, GitHub and waits. Each host's
/// state lives in its own lane inside [`Hosts`].
pub(crate) struct LiveRunner {
    ctx: Arc<RunCtx>,
    hosts: Hosts,
}

impl LiveRunner {
    pub fn new(ctx: Arc<RunCtx>) -> Self {
        Self {
            ctx,
            hosts: Hosts::default(),
        }
    }
}

impl NodeRunner for LiveRunner {
    async fn run(&self, req: StepRequest) -> StepResult {
        let ctx = StepCtx::new(&self.ctx, req.ordinal, &req.node.id);
        let node = &req.node;
        if req.attempt > 1 {
            ctx.log(format!("[{}] attempt {}", ctx.title(&node.id), req.attempt));
        }
        let executor = catalog().get(&node.module).map(|m| m.manifest.executor);
        if let Some(action) = ctx.service_op {
            return super::action::run_node(&ctx, &self.hosts, node, action).await;
        }
        if node.module == COPY_FILES && ctx.removing.is_none() {
            let result = copy::run_node(&ctx, node).await;
            outputs::store(&ctx);
            return result;
        }
        if ctx.dry_run {
            return dry_run(&ctx, &self.hosts, node, route(executor, false)).await;
        }
        let result = match route(executor, ctx.removing.is_some()) {
            Route::Remove => remove::remove_node(&ctx, &self.hosts, node).await,
            Route::Remote => remote::run_node(&ctx, &self.hosts, node).await,
            Route::Device => device::run_node(&ctx, node).await,
            Route::Wait => wait(&ctx, node).await,
            Route::Github => github::run_node(&ctx, node).await,
            Route::Unsupported => Err(Failure::new(
                FailureKind::Unsupported,
                format!("{} cannot run", node.module),
            )),
        };
        outputs::store(&ctx);
        result
    }

    async fn clean_up(&self) {
        self.hosts.clean_up(&self.ctx).await;
    }
}

/// One step of a dry run: an SSH step runs its check, every other step is
/// reported as unknown without reaching anything.
async fn dry_run(ctx: &StepCtx<'_>, hosts: &Hosts, node: &CheckedNode, route: Route) -> StepResult {
    let unknown = |why: &str| Ok(remote::dry_verdict(DryVerdict::Unknown, why));
    match route {
        Route::Remote | Route::Remove => remote::check_node(ctx, hosts, node).await,
        Route::Device => unknown("a phone step is not checked in a dry run"),
        Route::Github => unknown("a GitHub repository is checked only in a real run"),
        Route::Wait => unknown("a wait changes nothing"),
        Route::Unsupported => Err(Failure::new(
            FailureKind::Unsupported,
            format!("{} cannot run", node.module),
        )),
    }
}

/// The Wait node: sleeps, but a cancel ends it at once.
async fn wait(ctx: &StepCtx<'_>, node: &CheckedNode) -> StepResult {
    let secs = match node.params.get("seconds") {
        Some(ParamValue::Int(n)) => *n as u64,
        _ => 1,
    };
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if ctx.cancelled() {
            return Err(Failure::new(
                FailureKind::Cancelled,
                "cancelled during wait",
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(Outcome {
        detail: format!("{secs} s"),
        changed: None,
        exit_code: None,
        verdict: None,
    })
}

/// The failure of a step the user stopped.
pub(crate) fn cancelled_by_user() -> Failure {
    Failure::new(FailureKind::Cancelled, "cancelled by user")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_repository_step_goes_to_the_github_call_even_in_a_remove() {
        let executor = catalog()
            .get("integration.github_repo")
            .map(|m| m.manifest.executor);
        assert_eq!(executor, Some(Executor::Github));
        assert_eq!(route(executor, false), Route::Github);
        assert_eq!(route(executor, true), Route::Github);
    }

    #[test]
    fn host_steps_apply_or_remove_and_unknown_modules_cannot_run() {
        let deploy = catalog()
            .get("deployment.github_deploy")
            .map(|m| m.manifest.executor);
        assert_eq!(route(deploy, false), Route::Remote);
        assert_eq!(route(deploy, true), Route::Remove);
        assert_eq!(route(Some(Executor::Builtin), false), Route::Wait);
        assert_eq!(route(Some(Executor::Adb), false), Route::Device);
        assert_eq!(route(None, false), Route::Unsupported);
    }

    #[test]
    fn errors_from_other_parts_map_to_failure_kinds() {
        use ErrorCode::*;
        use FailureKind::{Cancelled as Stopped, Precondition, Refused};
        // (code, connecting to a host, a GitHub call, reaching a phone)
        let table = [
            (HostOffline, Refused, Refused, Refused),
            (Timeout, Refused, Refused, Refused),
            (InternalError, Refused, Precondition, Precondition),
            (DeviceOffline, Refused, Precondition, Refused),
            (Unauthenticated, Precondition, Precondition, Precondition),
            (Unauthorized, Precondition, Precondition, Precondition),
            (Conflict, Precondition, Precondition, Precondition),
            (InvalidInput, Precondition, Precondition, Precondition),
            (RouteStale, Refused, Precondition, Precondition),
            (AdbUnauthorized, Refused, Precondition, Precondition),
            (Cancelled, Stopped, Stopped, Stopped),
        ];
        for (code, connect, github, device) in table {
            assert_eq!(connect_kind(code), connect, "connect {code:?}");
            assert_eq!(github_kind(code), github, "github {code:?}");
            assert_eq!(device_kind(code), device, "device {code:?}");
        }
    }

    #[test]
    fn reaching_the_host_fails_as_refused_until_a_script_started() {
        assert_eq!(transport_kind(false), FailureKind::Refused);
        assert_eq!(transport_kind(true), FailureKind::Lost);
    }

    #[test]
    fn an_exit_failure_keeps_its_status() {
        let f = Failure::exit(3, "apply.sh failed with exit status 3");
        assert_eq!((f.kind, f.exit_code), (FailureKind::Exit, Some(3)));
        assert_eq!(Failure::exit(u32::MAX, "x").exit_code, None);
    }
}
