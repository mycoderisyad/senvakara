//! Real-host check of the WF-PROD run engine on two throw-away test hosts.
//!
//! Signs in to the hosts named `vps-test-*` in Hosts and, in order: surveys
//! them (read-only), runs hosts in parallel and one at a time, a failure that
//! skips what waits for it, a failure edge with continue-on-error, retry of
//! the failed nodes, a per-node time limit, and a clean-up. Every script
//! touches nothing outside `/tmp/sv-prod-probe` on the host, and the last
//! workflows remove that folder.
//!
//! The probe never starts the app on the owner's data folder: it copies the
//! app database (and its WAL files) to a scratch folder under the temp
//! directory, starts `App` there and deletes the folder at the end. Sign-in
//! uses the credentials already saved in Credential Manager; no host is
//! deleted (that would delete them). It exits non-zero if any check fails.
//!
//! Run: cargo run -p senvakara-app --example wf_prod_probe

use std::collections::HashMap;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use senvakara_app::workflow::{
    Binding, Edge, EdgeKind, FailureKind, Node, Permissions, When, Workflow,
};
use senvakara_app::{App, AppPaths, RunEvent, RunMode, RunRequest, RunStatus, Sink, StepStatus};
use tokio::runtime::Runtime;

/// The only hosts this probe may sign in to.
const PREFIX: &str = "vps-test-";
/// The only folder on a host the scripts may touch.
const DIR: &str = "/tmp/sv-prod-probe";

/// One read-only round: system, kernel, memory, disk, who we are, sudo and
/// the tools later scenarios lean on.
const SURVEY: &str = r#"
. /etc/os-release 2>/dev/null
echo "os      $ID $VERSION_ID ($PRETTY_NAME)"
echo "arch    $(uname -m)  kernel $(uname -r)"
echo "user    $(id -un) uid=$(id -u)"
echo "memory  $(awk '/MemTotal/ {printf "%d MB", $2/1024}' /proc/meminfo), swap $(awk '/SwapTotal/ {printf "%d MB", $2/1024}' /proc/meminfo)"
echo "disk    $(df -P -h / | awk 'NR==2 {print $4 " free of " $2}')"
for tool in apt-get dnf systemctl sudo docker ufw firewall-cmd sshd setsid sha256sum pgrep; do
  if command -v "$tool" >/dev/null 2>&1; then echo "tool    $tool yes"; else echo "tool    $tool no"; fi
done
echo "selinux $(getenforce 2>/dev/null || echo none)"
"#;

fn side(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

/// Copies the owner's app database and its WAL side files into `scratch`,
/// where `AppPaths::in_dir` looks for it.
fn copy_database(scratch: &Path) -> Result<()> {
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

// ------------------------------------------------------------------ graphs

fn node(id: &str, module: &str) -> Node {
    Node {
        id: id.into(),
        module: module.into(),
        title: id.into(),
        ..Default::default()
    }
}

/// A custom-script node that runs `apply` as the signed-in user.
fn script(id: &str, apply: &str) -> Node {
    let mut n = node(id, "automation.custom_script");
    n.scripts.insert("apply.sh".into(), apply.into());
    n
}

/// A script that leaves a file named `id` in the probe folder.
fn mark(id: &str) -> Node {
    script(id, &format!("mkdir -p {DIR} && echo {id} > {DIR}/{id}\n"))
}

fn edge(from: &str, to: &str, kind: EdgeKind, when: When) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
        when,
    }
}

/// `from` runs before `to` when `from` ended as `when` says.
fn after(from: &str, to: &str, when: When) -> Edge {
    edge(from, to, EdgeKind::After, when)
}

/// A workflow with one SSH anchor per host (`h0`, `h1`, ...); each action
/// runs on the host whose index comes first, in the order given.
fn graph(hosts: &[&str], actions: Vec<(usize, Node)>, order: Vec<Edge>) -> Workflow {
    let mut wf = Workflow {
        permissions: Permissions {
            shell: true,
            ..Permissions::default()
        },
        ..Workflow::default()
    };
    for (i, host_id) in hosts.iter().enumerate() {
        let mut anchor = node(&format!("h{i}"), "host.ssh");
        anchor.binding = Some(Binding::Host {
            host_id: (*host_id).into(),
        });
        wf.nodes.push(anchor);
    }
    for (host, action) in actions {
        wf.edges.push(edge(
            &action.id,
            &format!("h{host}"),
            EdgeKind::Target,
            When::Success,
        ));
        wf.nodes.push(action);
    }
    wf.edges.extend(order);
    wf
}

// -------------------------------------------------------------------- runs

/// One step event, reduced to what the checks read.
struct Seen {
    node: String,
    status: StepStatus,
    exit_code: Option<i32>,
    kind: Option<FailureKind>,
}

/// A finished run: its id, how it ended, how long it took and its step
/// events in the order they arrived.
struct Outcome {
    run_id: String,
    status: RunStatus,
    secs: f64,
    seen: Vec<Seen>,
}

impl Outcome {
    fn last(&self, node: &str) -> Option<&Seen> {
        self.seen.iter().rev().find(|s| s.node == node)
    }

    fn status_of(&self, node: &str) -> Option<StepStatus> {
        self.last(node).map(|s| s.status)
    }

    fn started(&self, node: &str) -> bool {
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
    fn overlapped(&self, a: &str, b: &str) -> bool {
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
struct Checks {
    failed: usize,
}

impl Checks {
    fn check(&mut self, ok: bool, what: impl Display) {
        if !ok {
            self.failed += 1;
        }
        println!("  {} {what}", if ok { "ok  " } else { "FAIL" });
    }
}

/// The app on the scratch folder, the test hosts and the checks so far.
struct Lab {
    backend: Runtime,
    app: Arc<App>,
    hosts: Vec<String>,
    checks: Checks,
}

impl Lab {
    fn save(&self, name: &str, wf: &Workflow) -> Result<String> {
        Ok(self.app.workflow_save(None, name.into(), wf)?.id)
    }

    /// Runs a saved workflow and collects its events until the run is done.
    fn run(&self, id: &str, mode: RunMode, parallel: Option<usize>) -> Result<Outcome> {
        let (tx, rx) = mpsc::channel();
        let sink: Sink<RunEvent> = Arc::new(move |e| tx.send(e).is_ok());
        let started = Instant::now();
        let request = RunRequest {
            workflow_id: id.into(),
            mode,
            sudo: None,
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
                    ..
                }) => {
                    println!("    {node_id}: {}", status.as_str());
                    seen.push(Seen {
                        node: node_id,
                        status,
                        exit_code,
                        kind: failure_kind,
                    });
                }
                Ok(RunEvent::Log { .. }) => {}
                Ok(RunEvent::Done { status, message }) => {
                    let secs = started.elapsed().as_secs_f64();
                    println!("    done: {} ({message}) in {secs:.1}s", status.as_str());
                    return Ok(Outcome {
                        run_id,
                        status,
                        secs,
                        seen,
                    });
                }
                Err(mpsc::RecvTimeoutError::Timeout) if started.elapsed().as_secs() > 120 => {
                    bail!("run did not finish in 120 s")
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(e) => bail!("events ended: {e}"),
            }
        }
    }

    /// Saves and runs a workflow of its own, in full.
    fn run_new(&self, name: &str, wf: &Workflow, parallel: Option<usize>) -> Result<Outcome> {
        let id = self.save(name, wf)?;
        self.run(&id, RunMode::Full, parallel)
    }

    /// Runs `script` on the host through the app's own connection and
    /// returns what it printed.
    fn exec(&self, host: usize, script: &str) -> Result<String> {
        let out = self.backend.block_on(async {
            let conn = self.app.state.connection(&self.hosts[host]).await?;
            anyhow::Ok(conn.exec(&["sh", "-c", script]).await?)
        })?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn host_ids(&self) -> Vec<&str> {
        self.hosts.iter().map(String::as_str).collect()
    }
}

// --------------------------------------------------------------- scenarios

fn survey(lab: &mut Lab) -> Result<()> {
    for i in 0..lab.hosts.len() {
        let out = lab.exec(i, SURVEY)?;
        print!("{out}");
        lab.checks.check(
            out.contains("user    "),
            format!("test host {} answered", i + 1),
        );
    }
    Ok(())
}

fn parallel_hosts(lab: &mut Lab) -> Result<()> {
    let apply = format!("mkdir -p {DIR} && sleep 8 && date +%s > {DIR}/done\n");
    let wf = graph(
        &lab.host_ids(),
        vec![(0, script("p0", &apply)), (1, script("p1", &apply))],
        Vec::new(),
    );
    let id = lab.save("probe parallel", &wf)?;
    let parallel = lab.run(&id, RunMode::Full, None)?;
    let serial = lab.run(&id, RunMode::Full, Some(1))?;
    let ok = |o: &Outcome| o.status == RunStatus::Succeeded;
    lab.checks
        .check(ok(&parallel) && ok(&serial), "both runs succeeded");
    lab.checks.check(
        parallel.secs < 14.0,
        format!("parallel run took {:.1}s (< 14 s)", parallel.secs),
    );
    lab.checks.check(
        serial.secs >= 16.0,
        format!("serial run took {:.1}s (>= 16 s)", serial.secs),
    );
    lab.checks.check(
        parallel.overlapped("p0", "p1"),
        "both steps were running at the same time",
    );
    Ok(())
}

/// Returns the failed run, for the retry scenario.
fn failure_skips(lab: &mut Lab) -> Result<(String, Outcome)> {
    let mut b = script("b", "exit 3\n");
    b.title = "b".into();
    let wf = graph(
        &lab.host_ids()[..1],
        vec![(0, mark("a")), (0, b), (0, mark("c")), (0, mark("d"))],
        vec![
            after("a", "b", When::Success),
            after("b", "c", When::Success),
        ],
    );
    let id = lab.save("probe failure", &wf)?;
    let out = lab.run(&id, RunMode::Full, None)?;
    let b = out.last("b");
    lab.checks.check(
        out.status_of("a") == Some(StepStatus::Succeeded),
        "A succeeded",
    );
    lab.checks.check(
        b.is_some_and(|s| {
            s.status == StepStatus::Failed
                && s.kind == Some(FailureKind::Exit)
                && s.exit_code == Some(3)
        }),
        "B failed with kind exit and exit code 3",
    );
    lab.checks.check(
        out.status_of("c") == Some(StepStatus::Skipped),
        "C was skipped",
    );
    lab.checks.check(
        out.status_of("d") == Some(StepStatus::Succeeded),
        "D succeeded",
    );
    lab.checks
        .check(out.status == RunStatus::Failed, "run status is failed");
    Ok((id, out))
}

fn failure_edge(lab: &mut Lab) -> Result<()> {
    let mut x = script("x", "exit 1\n");
    x.continue_on_error = true;
    let wf = graph(
        &lab.host_ids()[..1],
        vec![(0, x), (0, mark("y")), (0, mark("z"))],
        vec![
            after("x", "y", When::Success),
            after("x", "z", When::Failure),
        ],
    );
    let out = lab.run_new("probe failure edge", &wf, None)?;
    lab.checks
        .check(out.status_of("x") == Some(StepStatus::Failed), "X failed");
    lab.checks.check(
        out.status_of("y") == Some(StepStatus::Succeeded),
        "Y ran after X on a normal edge",
    );
    lab.checks.check(
        out.status_of("z") == Some(StepStatus::Succeeded),
        "Z ran after X on a failure edge",
    );
    lab.checks
        .check(out.status == RunStatus::Failed, "run status is failed");
    Ok(())
}

fn retry_failed(lab: &mut Lab, id: &str, earlier: &Outcome) -> Result<()> {
    let out = lab.run(id, RunMode::RetryFailed(earlier.run_id.clone()), None)?;
    lab.checks.check(
        out.run_id != earlier.run_id,
        "the retry is a run of its own",
    );
    lab.checks.check(
        out.started("b") && out.status_of("b") == Some(StepStatus::Failed),
        "B was dispatched again and failed again",
    );
    lab.checks.check(
        !out.started("c"),
        "C was not started (B failed, so it waits)",
    );
    lab.checks.check(
        !out.started("a") && !out.started("d"),
        "A and D were not run again",
    );
    Ok(())
}

fn time_limit(lab: &mut Lab) -> Result<()> {
    let mut slow = script("slow", "sleep 60\n");
    slow.timeout_secs = Some(10);
    let wf = graph(&lab.host_ids()[..1], vec![(0, slow)], Vec::new());
    let out = lab.run_new("probe timeout", &wf, None)?;
    lab.checks.check(
        out.last("slow").is_some_and(|s| {
            s.status == StepStatus::Failed && s.kind == Some(FailureKind::Timeout)
        }),
        "the slow node failed with kind timeout",
    );
    lab.checks.check(
        out.secs < 30.0,
        format!("it ended after {:.1}s (well under 60 s)", out.secs),
    );
    let left = lab.exec(
        0,
        "sleep 1; if pgrep -f 'slee[p] 60' >/dev/null; then echo alive; else echo gone; fi",
    )?;
    lab.checks
        .check(left.trim() == "gone", "no `sleep 60` is left on the host");
    Ok(())
}

fn clean_up(lab: &mut Lab) -> Result<()> {
    for i in 0..lab.hosts.len() {
        let wf = graph(
            &lab.host_ids()[i..=i],
            vec![(0, script("rm", &format!("rm -rf {DIR}\n")))],
            Vec::new(),
        );
        let out = lab.run_new(&format!("probe clean-up {i}"), &wf, None)?;
        let gone = lab.exec(i, &format!("[ -e {DIR} ] && echo there || echo gone"))?;
        lab.checks.check(
            out.status == RunStatus::Succeeded && gone.trim() == "gone",
            format!("probe folder removed on test host {}", i + 1),
        );
    }
    Ok(())
}

/// Runs one scenario; an error that stops it counts as a failed check.
fn scenario<T>(lab: &mut Lab, title: &str, body: impl FnOnce(&mut Lab) -> Result<T>) -> Option<T> {
    println!("== {title}");
    match body(lab) {
        Ok(value) => Some(value),
        Err(e) => {
            lab.checks.check(false, format!("stopped: {e:#}"));
            None
        }
    }
}

fn main() -> Result<()> {
    let scratch =
        std::env::temp_dir().join(format!("senvakara-wf-prod-probe-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    println!("== 0. safety: scratch data folder, test hosts only");
    let started = (|| -> Result<Lab> {
        copy_database(&scratch)?;
        let backend = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let app = App::start(AppPaths::in_dir(&scratch), backend.handle().clone())?;
        let hosts: Vec<String> = app
            .hosts_list()?
            .into_iter()
            .filter(|h| h.display_name.starts_with(PREFIX) && h.ssh.is_some())
            .map(|h| h.id)
            .collect();
        if hosts.len() < 2 {
            bail!(
                "need two hosts named {PREFIX}* in Hosts, found {}",
                hosts.len()
            );
        }
        Ok(Lab {
            backend,
            app,
            hosts,
            checks: Checks::default(),
        })
    })();
    let mut lab = match started {
        Ok(lab) => lab,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&scratch);
            return Err(e);
        }
    };
    lab.checks.check(
        true,
        format!("{} test hosts, data folder is scratch", lab.hosts.len()),
    );

    scenario(&mut lab, "1. survey (read-only)", survey);
    scenario(&mut lab, "2. parallel hosts", parallel_hosts);
    let failed = scenario(
        &mut lab,
        "3. a failure skips what waits for it",
        failure_skips,
    );
    scenario(
        &mut lab,
        "4. failure edge and continue_on_error",
        failure_edge,
    );
    match failed {
        Some((id, earlier)) => {
            scenario(&mut lab, "5. retry failed", |l| {
                retry_failed(l, &id, &earlier)
            });
        }
        None => lab
            .checks
            .check(false, "no failed run from step 3 to retry"),
    }
    scenario(&mut lab, "6. per-node time limit", time_limit);
    scenario(&mut lab, "7. clean up", clean_up);

    let failed = lab.checks.failed;
    let Lab { backend, app, .. } = lab;
    drop(app);
    backend.shutdown_background();
    if let Err(e) = std::fs::remove_dir_all(&scratch) {
        println!("could not delete {}: {e}", scratch.display());
    }
    if failed > 0 {
        bail!("{failed} check(s) failed");
    }
    println!("== all checks passed");
    Ok(())
}
