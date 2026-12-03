//! `guard` mode: one guarded run watched from the lifeline, the sabotage
//! put in place as soon as the guard's timer shows up on the host, and the
//! wait for the host's own rollback with its evidence.

use std::collections::HashMap;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use senvakara_app::workflow::FailureKind;
use senvakara_app::{RunEvent, RunMode, RunRequest, Secret, Sink, StepStatus};

use crate::lab::Lab;
use crate::lifeline::{Lifeline, Sabotage, GUARD_ROOT, TABLE};

/// How long one run may take.
const RUN_LIMIT: Duration = Duration::from_secs(600);
/// How often the lifeline looks for the guard's timer during a run.
const POLL: Duration = Duration::from_millis(700);
/// The guard timers on the host, one unit name per line.
const TIMERS: &str =
    "systemctl list-units --all --plain --no-legend 'sv-guard-*.timer' | awk '{ print $1 }'";
/// Programs the two `rollback.dnf.sh` scripts and the guard's `run.sh` run;
/// an AVC denial naming one of them would mean SELinux got in the way.
const ROLLBACK_PROGRAMS: &[&str] = &[
    "bash",
    "sh",
    "cp",
    "rm",
    "mv",
    "touch",
    "restorecon",
    "firewall-cmd",
    "firewalld",
    "systemctl",
    "nft",
    "logger",
    "semanage",
    "sshd",
    "python3",
];

/// A finished run of a one-node workflow, as the probe saw it.
pub(crate) struct Guarded<'l> {
    pub status: Option<StepStatus>,
    pub kind: Option<FailureKind>,
    pub detail: Option<String>,
    pub logs: Vec<String>,
    /// The guard's unit (without `.timer`), once its timer was seen.
    pub unit: Option<String>,
    /// When the guard was armed, to within one poll.
    pub armed_at: Option<Instant>,
    pub sabotage: Option<Sabotage<'l>>,
}

impl Guarded<'_> {
    pub fn succeeded(&self) -> bool {
        self.status == Some(StepStatus::Succeeded)
    }

    /// Status, failure kind and detail of the step, for a check line.
    pub fn summary(&self) -> String {
        format!(
            "{}{}{}",
            self.status.map_or("no status", |s| s.as_str()),
            self.kind
                .map_or(String::new(), |k| format!(", failure kind {}", k.as_str())),
            self.detail
                .as_deref()
                .map_or(String::new(), |d| format!(" ({d})"))
        )
    }

    /// Whether the run's log says the guard was disarmed after a new sign-in.
    pub fn disarmed(&self) -> bool {
        self.logs
            .iter()
            .any(|l| l.contains("the safety rollback on") && l.contains("is cancelled"))
    }
}

fn safe_unit(name: &str) -> bool {
    name.starts_with("sv-guard-")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Runs saved workflow `workflow` in full and follows step `node`. Through
/// the lifeline it looks for the guard's timer; when `block` is
/// `(port, secs)`, new SSH connections to `port` are blocked as soon as the
/// timer is there (before Senvakara's new sign-in, after the run's own
/// connection is long established).
pub(crate) fn run_guarded<'l>(
    lab: &Lab,
    life: &'l Lifeline,
    workflow: &str,
    node: &str,
    sudo: Secret,
    block: Option<(u16, u32)>,
) -> Result<Guarded<'l>> {
    let (tx, rx) = mpsc::channel();
    let sink: Sink<RunEvent> = Arc::new(move |e| tx.send(e).is_ok());
    let request = RunRequest {
        workflow_id: workflow.into(),
        mode: RunMode::Full,
        sudo: Some(sudo),
        sudo_by_host: HashMap::new(),
        serials: HashMap::new(),
        max_parallel_hosts: None,
    };
    let started = Instant::now();
    let run_id = lab
        .backend
        .block_on(lab.app.workflow_execute(request, sink))?;
    println!("    run {run_id}");
    let mut g = Guarded {
        status: None,
        kind: None,
        detail: None,
        logs: Vec::new(),
        unit: None,
        armed_at: None,
        sabotage: None,
    };
    // The guard's own log line arrives right after its timer was made.
    let mut hint: Option<Instant> = None;
    let mut polled: Option<Instant> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(RunEvent::Step {
                node_id,
                status,
                failure_kind,
                detail,
                ..
            }) if node_id == node => {
                g.status = Some(status);
                g.kind = failure_kind;
                g.detail = detail;
                println!("    {node_id}: {}", g.summary());
            }
            Ok(RunEvent::Step { .. }) => {}
            Ok(RunEvent::Log { text, .. }) => {
                println!("      | {text}");
                if hint.is_none() && text.contains("Safety net:") {
                    hint = Some(Instant::now());
                }
                g.logs.push(text);
            }
            Ok(RunEvent::Done { status, message }) => {
                println!(
                    "    done: {} ({message}) in {:.1}s",
                    status.as_str(),
                    started.elapsed().as_secs_f64()
                );
                return Ok(g);
            }
            Err(mpsc::RecvTimeoutError::Timeout) if started.elapsed() > RUN_LIMIT => {
                bail!("the run did not finish in {} s", RUN_LIMIT.as_secs())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(e) => bail!("events ended: {e}"),
        }
        let due = hint.is_some() || polled.is_none_or(|t| t.elapsed() >= POLL);
        if g.unit.is_some() || !due {
            continue;
        }
        polled = Some(Instant::now());
        let found = life.text(TIMERS)?;
        let Some(unit) = found.lines().map(str::trim).find(|l| !l.is_empty()) else {
            continue;
        };
        let unit = unit.trim_end_matches(".timer").to_string();
        if !safe_unit(&unit) {
            bail!("unexpected guard unit name {unit:?}");
        }
        let at = hint.unwrap_or_else(Instant::now);
        println!(
            "    guard timer {unit}.timer is on the host ({:.1} s after the run started)",
            (at - started).as_secs_f64()
        );
        g.unit = Some(unit);
        g.armed_at = Some(at);
        if let Some((port, secs)) = block {
            g.sabotage = Some(life.block_new_ssh(port, secs)?);
        }
    }
}

/// Waits until the guard's timer ran `rollback.sh` (its `.ran` marker is
/// there, its folder gone, its service no longer running) or `limit` s
/// after arming passed, printing the timer's own `list-timers` line as the
/// countdown. Returns the seconds from arming to when it was seen done.
fn wait_rollback(
    life: &Lifeline,
    unit: &str,
    armed_at: Instant,
    limit: u64,
) -> Result<Option<f64>> {
    let script = format!(
        "u={unit}; d={GUARD_ROOT}/$u\n\
         systemctl list-timers --all --no-legend \"$u.timer\" | grep -v 'timers listed'\n\
         echo @@\n[ -d \"$d\" ] && echo dir\n[ -e \"$d.ran\" ] && echo ran\n\
         echo \"service $(systemctl is-active \"$u.service\" 2>/dev/null)\"\n"
    );
    let mut printed: Option<Instant> = None;
    loop {
        let out = life.text(&script)?;
        let (timer, state) = out.split_once("@@").unwrap_or((out.as_str(), ""));
        let has = |word: &str| state.lines().any(|l| l.trim() == word);
        let elapsed = armed_at.elapsed().as_secs_f64();
        let running = state.contains("service active") || state.contains("service activating");
        if has("ran") && !has("dir") && !running {
            println!("    {elapsed:.0} s after arming: the timer ran rollback.sh and removed its backup folder");
            return Ok(Some(elapsed));
        }
        if printed.is_none_or(|t| t.elapsed() >= Duration::from_secs(15)) {
            printed = Some(Instant::now());
            let line = timer.trim();
            let line = if line.is_empty() {
                "(no timer listed)"
            } else {
                line
            };
            println!("    {elapsed:>4.0} s | {line}");
        }
        if elapsed > limit as f64 {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}

/// Prints the rollback's journal and the recent AVC records; checks that
/// `tagged` was logged and that no denial names a program the rollback runs.
fn evidence(lab: &mut Lab, life: &Lifeline, unit: &str, tagged: &str) -> Result<()> {
    let script = format!(
        "journalctl -u {unit}.service --no-pager -o short-iso -n 40 2>&1\necho @@\n\
         journalctl -t senvakara --since '20 min ago' --no-pager -o short-iso 2>&1 | tail -n 10\necho @@\n\
         if command -v ausearch >/dev/null 2>&1; then ausearch -m AVC -ts recent 2>&1 | tail -n 80; else echo '@no-ausearch'; fi\n"
    );
    let out = life.text(&script)?;
    let parts: Vec<&str> = out.split("@@\n").collect();
    let part = |i: usize| parts.get(i).copied().unwrap_or("");
    for (i, title) in [
        "journal of the rollback unit",
        "journal tag senvakara",
        "ausearch -m AVC -ts recent",
    ]
    .iter()
    .enumerate()
    {
        println!("    {title}:");
        for line in part(i).lines() {
            println!("      | {line}");
        }
    }
    lab.checks.check(
        part(1).contains(tagged),
        format!("the journal shows `{tagged}` logged by rollback.dnf.sh"),
    );
    if part(2).contains("@no-ausearch") {
        lab.checks
            .skip("ausearch is not installed: AVC denials not checked");
        return Ok(());
    }
    let denied: Vec<&str> = part(2).lines().filter(|l| l.contains("denied")).collect();
    let ours: Vec<&&str> = denied
        .iter()
        .filter(|l| {
            ROLLBACK_PROGRAMS
                .iter()
                .any(|p| l.contains(&format!("comm=\"{p}\"")))
        })
        .collect();
    lab.checks.check(
        ours.is_empty(),
        format!(
            "no AVC denial names a program of the rollback ({} denial line(s) in the last 10 min, {} of them ours)",
            denied.len(),
            ours.len()
        ),
    );
    Ok(())
}

/// What both sabotaged scenarios prove the same way: the sabotage was in
/// place, the step did not succeed, Senvakara did not disarm, a new
/// connection to `port` is refused, the host's own timer ran the rollback
/// within `secs` + 30 s and the journal and audit log say so. The guard's
/// `.ran` marker is removed afterwards, as the app's disarm would.
pub(crate) fn prove_rollback(
    lab: &mut Lab,
    life: &Lifeline,
    g: &Guarded,
    port: u16,
    secs: u32,
    tagged: &str,
) -> Result<()> {
    lab.checks.check(
        g.sabotage.is_some(),
        "the sabotage was placed as soon as the guard timer was on the host",
    );
    lab.checks.check(
        !g.succeeded(),
        format!("the step did not end as succeeded: {}", g.summary()),
    );
    lab.checks.check(
        g.kind == Some(FailureKind::Lost),
        "its failure kind is `lost` (Senvakara could not sign in again)",
    );
    if g.succeeded() || g.disarmed() {
        // The change is in place and disarmed: there is no rollback to wait for.
        bail!("Senvakara signed in and disarmed before the sabotage was in place, so nothing was proven");
    }
    let (Some(unit), Some(armed_at)) = (g.unit.as_deref(), g.armed_at) else {
        bail!("the guard timer was never seen on the host");
    };
    let hits = life.text(&format!(
        "nft list chain inet {TABLE} input 2>&1 | grep -o 'packets [0-9]*'"
    ))?;
    let packets: u64 = hits
        .trim()
        .strip_prefix("packets ")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    lab.checks.check(
        packets > 0,
        format!("the sabotage rule refused {packets} new connection(s) so far (Senvakara's sign-in, and on a public port any other client too)"),
    );
    let listed = life.text(&format!(
        "systemctl list-timers --all --no-legend {unit}.timer | grep -v 'timers listed'"
    ))?;
    lab.checks.check(
        !listed.trim().is_empty() && !g.disarmed(),
        format!(
            "Senvakara did not disarm; the timer is still due: {}",
            if listed.trim().is_empty() {
                "(no timer)"
            } else {
                listed.trim()
            }
        ),
    );
    let own = life.new_sign_in(Some(port), 25);
    lab.checks.check(
        own.is_err(),
        format!(
            "the probe's own new connection to port {port} is refused too ({})",
            own.as_ref()
                .err()
                .map_or("it signed in".into(), |e| format!("{e:#}"))
        ),
    );
    let limit = u64::from(secs) + 30;
    match wait_rollback(life, unit, armed_at, limit + 30)? {
        Some(t) => lab.checks.check(
            t <= limit as f64,
            format!(
                "the host's timer ran the rollback {t:.0} s after arming (limit {secs} s + 30 s)"
            ),
        ),
        None => lab.checks.check(
            false,
            format!("NO ROLLBACK within {} s of arming", limit + 30),
        ),
    }
    evidence(lab, life, unit, tagged)?;
    let left = life.text(&format!(
        "rm -f -- {GUARD_ROOT}/{unit}.ran; ls -A {GUARD_ROOT} 2>/dev/null | grep -F {unit} || true"
    ))?;
    lab.checks.check(
        left.trim().is_empty(),
        "the guard's folder is gone (its .ran marker removed by the probe, as the app's disarm does)",
    );
    Ok(())
}

/// Takes the sabotage away, then proves that a brand-new connection to
/// `port` signs in.
pub(crate) fn end_sabotage(
    lab: &mut Lab,
    life: &Lifeline,
    g: &mut Guarded,
    port: u16,
) -> Result<()> {
    if let Some(mut sabotage) = g.sabotage.take() {
        let gone = sabotage.remove()?;
        lab.checks.check(
            gone,
            format!("sabotage removed (nft table inet {TABLE} gone)"),
        );
    }
    let fresh = life.new_sign_in(Some(port), 30);
    lab.checks.check(
        fresh.is_ok(),
        format!(
            "a brand-new connection to port {port} signs in{}",
            fresh
                .err()
                .map_or(String::new(), |e| format!(": FAILED ({e:#})"))
        ),
    );
    Ok(())
}
