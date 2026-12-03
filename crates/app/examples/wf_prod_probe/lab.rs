//! The app on a scratch data folder, the test hosts and the run helpers
//! every check uses.

use std::collections::HashMap;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use senvakara_app::workflow::{FailureKind, Workflow};
use senvakara_app::{
    App, AppPaths, DryVerdict, PreflightReport, PreflightRequest, RunEvent, RunMode, RunRequest,
    RunStatus, Secret, Sink, StepStatus,
};
use tokio::runtime::Runtime;

/// The only hosts this probe may sign in to.
pub(crate) const PREFIX: &str = "vps-test-";

fn side(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

/// Copies the owner's app database and its WAL side files into `scratch`,
/// where `AppPaths::in_dir` looks for it.
pub(crate) fn copy_database(scratch: &Path) -> Result<()> {
    let source =
        PathBuf::from(std::env::var("APPDATA")?).join("dev.senvakara.desktop/senvakara.db");
    let target = AppPaths::in_dir(scratch).db_path;
    std::fs::copy(&source, &target).context("copy app database")?;
    for suffix in ["-wal", "-shm"] {
        if side(&source, suffix).exists() {
            std::fs::copy(side(&source, suffix), side(&target, suffix))
                .context("copy app database side file")?;
        }
    }
    Ok(())
}

/// One step event, reduced to what the checks read.
pub(crate) struct Seen {
    pub node: String,
    pub status: StepStatus,
    pub exit_code: Option<i32>,
    pub kind: Option<FailureKind>,
    pub verdict: Option<DryVerdict>,
}

/// A finished run: its id, how it ended, its closing sentence, how long it
/// took and its step events in the order they arrived.
pub(crate) struct Outcome {
    pub run_id: String,
    pub status: RunStatus,
    pub message: String,
    pub secs: f64,
    pub seen: Vec<Seen>,
}

impl Outcome {
    pub fn last(&self, node: &str) -> Option<&Seen> {
        self.seen.iter().rev().find(|s| s.node == node)
    }

    pub fn status_of(&self, node: &str) -> Option<StepStatus> {
        self.last(node).map(|s| s.status)
    }

    pub fn verdict_of(&self, node: &str) -> Option<DryVerdict> {
        self.last(node).and_then(|s| s.verdict)
    }

    pub fn started(&self, node: &str) -> bool {
        self.seen
            .iter()
            .any(|s| s.node == node && s.status == StepStatus::Running)
    }

    /// Position of the first event of `node` that satisfies `pred`.
    fn first(&self, node: &str, pred: impl Fn(StepStatus) -> bool) -> Option<usize> {
        self.seen
            .iter()
            .position(|s| s.node == node && pred(s.status))
    }

    /// Whether both nodes were `Running` before either one ended.
    pub fn overlapped(&self, a: &str, b: &str) -> bool {
        let running = |s| s == StepStatus::Running;
        let ended = |s| matches!(s, StepStatus::Succeeded | StepStatus::Failed);
        match (
            self.first(a, running),
            self.first(b, running),
            self.first(a, ended),
            self.first(b, ended),
        ) {
            (Some(sa), Some(sb), Some(ea), Some(eb)) => sa.max(sb) < ea.min(eb),
            _ => false,
        }
    }
}

/// Counts the checks that failed and prints one line per check.
#[derive(Default)]
pub(crate) struct Checks {
    pub failed: usize,
}

impl Checks {
    pub fn check(&mut self, ok: bool, what: impl Display) {
        if !ok {
            self.failed += 1;
        }
        println!("  {} {what}", if ok { "ok  " } else { "FAIL" });
    }

    /// A check that cannot run on these hosts; not a failure.
    pub fn skip(&self, what: impl Display) {
        println!("  skip {what}");
    }
}

/// The app on the scratch folder, the test hosts and the checks so far.
pub(crate) struct Lab {
    pub backend: Runtime,
    pub app: Arc<App>,
    pub hosts: Vec<String>,
    pub checks: Checks,
    /// How long [`Lab::run_as`] waits for a run to finish.
    pub run_limit_secs: u64,
}

impl Lab {
    /// Copies the owner's database into `scratch`, starts the app there and
    /// finds the test hosts (named `vps-test-*`, with an SSH endpoint).
    pub fn start(scratch: &Path) -> Result<Lab> {
        Lab::start_with(scratch, 2)
    }

    /// Like [`Lab::start`], for a check that needs `min_hosts` test hosts.
    pub fn start_with(scratch: &Path, min_hosts: usize) -> Result<Lab> {
        copy_database(scratch)?;
        let backend = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let app = App::start(AppPaths::in_dir(scratch), backend.handle().clone())?;
        let hosts: Vec<String> = app
            .hosts_list()?
            .into_iter()
            .filter(|h| h.display_name.starts_with(PREFIX) && h.ssh.is_some())
            .map(|h| h.id)
            .collect();
        if hosts.len() < min_hosts {
            bail!(
                "need {min_hosts} host(s) named {PREFIX}* in Hosts, found {}",
                hosts.len()
            );
        }
        Ok(Lab {
            backend,
            app,
            hosts,
            checks: Checks::default(),
            run_limit_secs: 120,
        })
    }

    pub fn save(&self, name: &str, wf: &Workflow) -> Result<String> {
        Ok(self.app.workflow_save(None, name.into(), wf)?.id)
    }

    /// Runs a saved workflow and collects its events until the run is done.
    pub fn run(&self, id: &str, mode: RunMode, parallel: Option<usize>) -> Result<Outcome> {
        self.run_as(id, mode, parallel, None)
    }

    /// Like [`Lab::run`], with the sudo password for steps that run as root.
    pub fn run_as(
        &self,
        id: &str,
        mode: RunMode,
        parallel: Option<usize>,
        sudo: Option<Secret>,
    ) -> Result<Outcome> {
        let (tx, rx) = mpsc::channel();
        let sink: Sink<RunEvent> = Arc::new(move |e| tx.send(e).is_ok());
        let started = Instant::now();
        let request = RunRequest {
            workflow_id: id.into(),
            mode,
            sudo,
            sudo_by_host: HashMap::new(),
            serials: HashMap::new(),
            max_parallel_hosts: parallel,
        };
        let run_id = self
            .backend
            .block_on(self.app.workflow_execute(request, sink))?;
        let mut seen = Vec::new();
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(RunEvent::Step {
                    node_id,
                    status,
                    exit_code,
                    failure_kind,
                    verdict,
                    ..
                }) => {
                    match verdict {
                        Some(v) => println!("    {node_id}: {} ({})", status.as_str(), v.as_str()),
                        None => println!("    {node_id}: {}", status.as_str()),
                    }
                    seen.push(Seen {
                        node: node_id,
                        status,
                        exit_code,
                        kind: failure_kind,
                        verdict,
                    });
                }
                Ok(RunEvent::Log { .. }) => {}
                Ok(RunEvent::Done { status, message }) => {
                    let secs = started.elapsed().as_secs_f64();
                    println!("    done: {} ({message}) in {secs:.1}s", status.as_str());
                    return Ok(Outcome {
                        run_id,
                        status,
                        message,
                        secs,
                        seen,
                    });
                }
                Err(mpsc::RecvTimeoutError::Timeout)
                    if started.elapsed().as_secs() > self.run_limit_secs =>
                {
                    bail!("run did not finish in {} s", self.run_limit_secs)
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(e) => bail!("events ended: {e}"),
            }
        }
    }

    /// Saves and runs a workflow of its own, in full.
    pub fn run_new(&self, name: &str, wf: &Workflow, parallel: Option<usize>) -> Result<Outcome> {
        let id = self.save(name, wf)?;
        self.run(&id, RunMode::Full, parallel)
    }

    /// Preflight of a saved workflow; changes nothing on a host.
    pub fn preflight(
        &self,
        id: &str,
        mode: RunMode,
        sudo: Option<Secret>,
    ) -> Result<PreflightReport> {
        let request = PreflightRequest {
            workflow_id: id.into(),
            mode,
            sudo,
            sudo_by_host: HashMap::new(),
        };
        Ok(self
            .backend
            .block_on(self.app.workflow_preflight(request))?)
    }

    /// Runs `script` on the host through the app's own connection and
    /// returns what it printed.
    pub fn exec(&self, host: usize, script: &str) -> Result<String> {
        let out = self.backend.block_on(async {
            let conn = self.app.state.connection(&self.hosts[host]).await?;
            anyhow::Ok(conn.exec(&["sh", "-c", script]).await?)
        })?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn host_ids(&self) -> Vec<&str> {
        self.hosts.iter().map(String::as_str).collect()
    }

    /// The first test host whose `/etc/os-release` `ID` satisfies `wanted`,
    /// read through the app's connection (never by the host's name).
    pub fn host_with_os(&self, wanted: impl Fn(&str) -> bool) -> Result<Option<usize>> {
        for host in 0..self.hosts.len() {
            let id = self.exec(
                host,
                ". /etc/os-release 2>/dev/null; echo \"${ID:-unknown}\"",
            )?;
            if wanted(id.trim()) {
                return Ok(Some(host));
            }
        }
        Ok(None)
    }

    /// The sudo password for steps that run as root on `host`: the
    /// `SV_PROBE_SUDO_PASSWORD` variable, else the sign-in password saved in
    /// Credential Manager (what the run confirmation asks the user to type),
    /// else a placeholder that only works with passwordless sudo. Held in
    /// memory and never printed.
    pub fn sudo_secret(&self, host: usize) -> Secret {
        let typed = std::env::var("SV_PROBE_SUDO_PASSWORD").ok();
        Secret::new(
            typed
                .or_else(|| self.saved_password(host))
                .unwrap_or_else(|| "unused".into()),
        )
    }

    fn saved_password(&self, host: usize) -> Option<String> {
        let record = self
            .app
            .state
            .db
            .lock()
            .unwrap()
            .get_host(&self.hosts[host])
            .ok()?;
        let reference = record.ssh?.password_ref?;
        self.app.state.secrets.as_ref()?.get(&reference).ok()?
    }
}
