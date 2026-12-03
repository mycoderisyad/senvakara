//! `modules` mode: bundled modules on one test host, chained in the order
//! given, with their default settings.
//!
//! ```text
//! wf_prod_probe modules <os-id> <dry|run|remove> <module id>... [--set module.param=value]...
//! ```
//!
//! The host is the first `vps-test-*` host whose `/etc/os-release` `ID` is
//! `<os-id>` (read through the app's connection, never by name). One
//! workflow is built with an SSH anchor for it and one node per module,
//! each after the one before it, with every permission a module may ask for.
//! The sudo password is `SV_PROBE_SUDO_PASSWORD` (else the saved sign-in
//! password, as in the other checks).
//!
//! - `dry`: a dry run; prints each module's verdict.
//! - `run`: preflight, a normal run that prints each step's status and
//!   failure kind and, for a failed step, the last [`LOG_LINES`] log lines,
//!   then the state and detail of every node.
//! - `remove`: each node's `remove.sh` through `workflow_remove`, last module
//!   first, then the node states again.
//!
//! It works on the scratch copy of the database like the other modes and
//! never deletes a host. A setting without a default that no `--set` names
//! stops it before anything is sent.

use std::collections::BTreeMap;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use senvakara_app::workflow::{Edge, EdgeKind, Module, ParamKind, When};
use senvakara_app::{
    catalog, FlowEvent, PreflightLevel, RunMode, RunStatus, Sink, StepStatus, WorkflowRemoveRequest,
};
use serde_json::Value;

use crate::graphs::{after, grant_all, graph, node};
use crate::history::read_log;
use crate::lab::Lab;

/// Log lines printed for a failed step.
const LOG_LINES: usize = 30;
/// How long one run may take: a package update is slow.
const RUN_LIMIT_SECS: u64 = 3600;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Dry,
    Run,
    Remove,
}

/// The command line after `modules`.
pub(crate) struct Request {
    os_id: String,
    action: Action,
    modules: Vec<String>,
    /// `--set module.param=value`, by module id and setting name.
    sets: BTreeMap<(String, String), String>,
}

const USAGE: &str = "usage: wf_prod_probe modules <os-id> <dry|run|remove> <module id>... \
                     [--set module.param=value]...";

/// Reads `<os-id> <dry|run|remove> <module id>... [--set module.param=value]...`.
pub(crate) fn parse(args: impl Iterator<Item = String>) -> Result<Request> {
    let mut args = args.peekable();
    let os_id = args.next().with_context(|| USAGE)?;
    let action = match args.next().as_deref() {
        Some("dry") => Action::Dry,
        Some("run") => Action::Run,
        Some("remove") => Action::Remove,
        _ => bail!("{USAGE}"),
    };
    let (mut modules, mut sets) = (Vec::new(), BTreeMap::new());
    while let Some(arg) = args.next() {
        if arg == "--set" {
            let pair = args.next().context("--set needs module.param=value")?;
            let (target, value) = pair
                .split_once('=')
                .with_context(|| format!("--set {pair}: expected module.param=value"))?;
            // A module id is `category.name`, so the setting is after the second dot.
            let mut parts = target.splitn(3, '.');
            let (Some(category), Some(name), Some(param)) =
                (parts.next(), parts.next(), parts.next())
            else {
                bail!("--set {pair}: the name must be <category>.<module>.<setting>");
            };
            sets.insert(
                (format!("{category}.{name}"), param.to_string()),
                value.to_string(),
            );
        } else if arg.starts_with("--") {
            bail!("unknown option {arg}. {USAGE}");
        } else {
            modules.push(arg);
        }
    }
    if modules.is_empty() {
        bail!("name at least one module id. {USAGE}");
    }
    for id in &modules {
        let module = catalog()
            .get(id)
            .with_context(|| format!("{id} is not a bundled module"))?;
        if module.manifest.executor != senvakara_app::workflow::Executor::SshScript {
            bail!("{id} runs nothing on an SSH host");
        }
    }
    for (module, param) in sets.keys() {
        if !modules.contains(module) {
            bail!("--set names {module}.{param}, but {module} is not in the list");
        }
    }
    Ok(Request {
        os_id,
        action,
        modules,
        sets,
    })
}

/// A `--set` text as the setting's kind holds it in the graph.
fn typed(module: &Module, param: &str, text: &str) -> Result<Value> {
    let spec = module
        .param(param)
        .with_context(|| format!("{} has no setting {param}", module.manifest.id))?;
    Ok(match spec.kind {
        ParamKind::Bool => Value::Bool(match text {
            "true" | "yes" | "1" => true,
            "false" | "no" | "0" => false,
            _ => bail!("{param} is on or off: use true or false"),
        }),
        ParamKind::Int | ParamKind::Port => Value::from(
            text.parse::<i64>()
                .with_context(|| format!("{param} is a number"))?,
        ),
        _ => Value::String(text.to_string()),
    })
}

/// The settings of each node: only what `--set` names; the rest is the
/// module's default. A required setting with neither stops the probe.
fn settings(request: &Request) -> Result<Vec<BTreeMap<String, Value>>> {
    let mut all = Vec::new();
    for id in &request.modules {
        let module = catalog().get(id).context("checked in parse")?;
        let mut values = BTreeMap::new();
        for ((set_module, param), text) in &request.sets {
            if set_module == id {
                values.insert(param.clone(), typed(module, param, text)?);
            }
        }
        for spec in &module.manifest.params {
            if spec.required && spec.default.is_none() && !values.contains_key(&spec.name) {
                bail!(
                    "{id} needs a value for {}, which has no default: add --set {id}.{}=<value>",
                    spec.name,
                    spec.name
                );
            }
        }
        all.push(values);
    }
    Ok(all)
}

fn show_log_tail(lab: &Lab, run_id: &str, ordinal: usize) {
    match read_log(lab, run_id, ordinal, 64 * 1024) {
        Ok((text, _)) => {
            let lines: Vec<&str> = text.lines().collect();
            let from = lines.len().saturating_sub(LOG_LINES);
            println!("      last {} log lines:", lines.len() - from);
            for line in &lines[from..] {
                println!("        | {line}");
            }
        }
        Err(e) => println!("      (the log could not be read: {e:#})"),
    }
}

/// Every step of a finished run: its status, failure kind and, for a failed
/// one, the tail of its log.
fn report_steps(lab: &mut Lab, run_id: &str, dry: bool) -> Result<usize> {
    let detail = lab.app.workflow_run_detail(run_id)?;
    let mut failed = 0;
    for step in &detail.steps {
        let kind = step
            .failure_kind
            .map_or(String::new(), |k| format!(", failure kind {k:?}"));
        let verdict = step
            .verdict
            .filter(|_| dry)
            .map_or(String::new(), |v| format!(", verdict {}", v.as_str()));
        println!(
            "    {}: {}{verdict}{kind}{}",
            step.module_id,
            step.status,
            step.detail
                .as_deref()
                .map_or(String::new(), |d| format!(" ({d})"))
        );
        if step.status == "failed" {
            failed += 1;
            show_log_tail(lab, run_id, step.ordinal);
        }
    }
    Ok(failed)
}

fn print_states(lab: &Lab, workflow_id: &str, host: &str, ids: &[String]) -> Result<()> {
    let states = lab.backend.block_on(lab.app.workflow_node_states(
        workflow_id.into(),
        host.into(),
        true,
    ))?;
    println!("  node states:");
    for view in &states {
        let module = view
            .node_id
            .strip_prefix('m')
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| ids.get(n))
            .map_or(view.node_id.as_str(), String::as_str);
        println!("    {module}: {:?} ({})", view.state, view.detail);
    }
    Ok(())
}

/// Builds the workflow, saves it and returns its id with the host id.
fn build(lab: &Lab, request: &Request, host: usize) -> Result<String> {
    let values = settings(request)?;
    let mut actions = Vec::new();
    let mut order: Vec<Edge> = Vec::new();
    for (i, id) in request.modules.iter().enumerate() {
        let mut n = node(&format!("m{i}"), id);
        n.params = values[i].clone();
        if i > 0 {
            order.push(after(&format!("m{}", i - 1), &n.id, When::Success));
        }
        actions.push((0, n));
    }
    let mut wf = graph(&[lab.hosts[host].as_str()], actions, order);
    grant_all(&mut wf);
    debug_assert!(wf.edges.iter().any(|e| e.kind == EdgeKind::Target));
    lab.save("probe modules", &wf)
}

pub(crate) fn run(lab: &mut Lab, request: &Request) -> Result<()> {
    lab.run_limit_secs = RUN_LIMIT_SECS;
    let Some(host) = lab.host_with_os(|id| id == request.os_id)? else {
        bail!(
            "no test host (vps-test-*) reports ID={} in /etc/os-release",
            request.os_id
        );
    };
    println!(
        "== modules on the {} test host: {}",
        request.os_id,
        request.modules.join(", ")
    );
    let workflow = build(lab, request, host)?;
    if std::env::var_os("SV_PROBE_SUDO_PASSWORD").is_none() {
        println!(
            "  SV_PROBE_SUDO_PASSWORD is not set: using the sign-in password saved for the host"
        );
    }
    let sudo = lab.sudo_secret(host);
    match request.action {
        Action::Dry => dry(lab, &workflow, sudo),
        Action::Run => full(lab, &workflow, host, sudo, &request.modules),
        Action::Remove => remove(lab, &workflow, host, sudo, &request.modules),
    }
}

fn dry(lab: &mut Lab, workflow: &str, sudo: senvakara_app::Secret) -> Result<()> {
    let out = lab.run_as(workflow, RunMode::DryRun, None, Some(sudo))?;
    let failed = report_steps(lab, &out.run_id, true)?;
    lab.checks.check(
        out.status == RunStatus::Succeeded && failed == 0,
        format!("the dry run finished ({})", out.message),
    );
    Ok(())
}

fn full(
    lab: &mut Lab,
    workflow: &str,
    host: usize,
    sudo: senvakara_app::Secret,
    modules: &[String],
) -> Result<()> {
    println!("  preflight:");
    let report = lab.preflight(workflow, RunMode::Full, Some(sudo.clone()))?;
    for item in &report.items {
        println!("    {:?} {}: {}", item.level, item.code, item.message);
    }
    let blockers = report
        .items
        .iter()
        .filter(|i| i.level == PreflightLevel::Blocker)
        .count();
    lab.checks.check(
        report.can_run && blockers == 0,
        format!("preflight can run ({blockers} blockers)"),
    );
    if !report.can_run {
        return Ok(());
    }
    println!("  run:");
    let out = lab.run_as(workflow, RunMode::Full, None, Some(sudo))?;
    let failed = report_steps(lab, &out.run_id, false)?;
    let ended = out.seen.iter().all(|s| s.status != StepStatus::Running);
    lab.checks.check(
        out.status == RunStatus::Succeeded && failed == 0 && ended,
        format!("the run succeeded ({})", out.message),
    );
    print_states(lab, workflow, &lab.hosts[host].clone(), modules)
}

fn remove(
    lab: &mut Lab,
    workflow: &str,
    host: usize,
    sudo: senvakara_app::Secret,
    modules: &[String],
) -> Result<()> {
    for (i, id) in modules.iter().enumerate().rev() {
        println!("  remove {id}:");
        let (tx, rx) = mpsc::channel();
        let sink: Sink<FlowEvent> = Arc::new(move |e| tx.send(e).is_ok());
        let request = WorkflowRemoveRequest {
            workflow_id: workflow.into(),
            node_id: format!("m{i}"),
            sudo: Some(sudo.clone()),
        };
        let run_id = lab
            .backend
            .block_on(lab.app.workflow_remove(request, sink))?;
        let mut logs: Vec<String> = Vec::new();
        let mut done = None;
        let limit = std::time::Instant::now();
        while done.is_none() {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(FlowEvent::Log { text }) => logs.push(text),
                Ok(FlowEvent::Step { status, name, .. }) => println!("    {name}: {status}"),
                Ok(FlowEvent::Done { status, message }) => done = Some((status, message)),
                Err(mpsc::RecvTimeoutError::Timeout)
                    if limit.elapsed().as_secs() > RUN_LIMIT_SECS =>
                {
                    bail!("the removal of {id} did not finish in {RUN_LIMIT_SECS} s")
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(e) => bail!("events ended: {e}"),
            }
        }
        let (status, message) = done.context("no end event")?;
        let ok = status == "succeeded";
        lab.checks.check(
            ok,
            format!("remove {id}: {status} ({message}), run {run_id}"),
        );
        if !ok {
            let from = logs.len().saturating_sub(LOG_LINES);
            for line in &logs[from..] {
                println!("        | {line}");
            }
        }
    }
    print_states(lab, workflow, &lab.hosts[host].clone(), modules)
}
