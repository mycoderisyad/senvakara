//! `guard` mode, scenarios 1 and 2: `networking.firewall` (firewalld
//! variant) with its new sign-in sabotaged, then without.

use std::collections::BTreeMap;

use anyhow::Result;
use serde_json::Value;

use crate::guard::{one_node, run_cleanup, Plan, SSH_PORT};
use crate::guard_run::{end_sabotage, prove_rollback, run_guarded};
use crate::host_state::Snapshot;
use crate::lab::Lab;
use crate::lifeline::Lifeline;

const MODULE: &str = "networking.firewall";

/// The node's settings: `allow` when given, else the module's default.
fn allow(port: Option<&str>) -> BTreeMap<String, Value> {
    port.map(|p| ("allow".to_string(), Value::String(p.into())))
        .into_iter()
        .collect()
}

/// Prints the differences from the baseline and checks there are none.
fn same_as_baseline(lab: &mut Lab, now: &Snapshot, base: &Snapshot, what: &str) {
    let diffs = now.differences(base);
    for d in &diffs {
        println!("    differs: {d}");
    }
    lab.checks.check(diffs.is_empty(), what);
}

/// Scenario 1: the apply really changes firewalld (one more allowed port)
/// and arms the guard; new SSH connections to 22 are refused from then on,
/// so Senvakara's post-apply sign-in fails and the host's timer must put
/// firewalld back as it was.
pub(crate) fn rollback(lab: &mut Lab, life: &Lifeline, base: &Snapshot, plan: &Plan) -> Result<()> {
    let port = format!("{}/tcp", plan.extra);
    println!("  {MODULE} with allow = {port}; new connections to port {SSH_PORT} are refused once the guard is armed");
    let wf = one_node(lab, plan.host, "fw", MODULE, allow(Some(&port)))?;
    let sudo = lab.sudo_secret(plan.host);
    let block = (SSH_PORT, plan.fw_secs + 150);
    let mut g = run_guarded(lab, life, &wf, "fw", sudo, Some(block))?;
    prove_rollback(
        lab,
        life,
        &g,
        SSH_PORT,
        plan.fw_secs,
        "Firewall rolled back",
    )?;
    let now = Snapshot::read(life)?;
    same_as_baseline(
        lab,
        &now,
        base,
        "firewalld equals the baseline zone by zone, runtime and permanent (sshd and guard state too)",
    );
    let left = now.zones_with_port(&port);
    lab.checks.check(
        left.is_empty(),
        format!("{port} is allowed nowhere ({left:?})"),
    );
    println!(
        "  note: the rollback's firewall-cmd --reload drops runtime-only rules, so fail2ban's bans went with it ({} ban rule(s) before, {} now)",
        base.bans, now.bans
    );
    end_sabotage(lab, life, &mut g, SSH_PORT)
}

/// Scenario 2: the same node without sabotage succeeds and is disarmed;
/// then the node with its original settings, and the port taken away again.
pub(crate) fn happy(lab: &mut Lab, life: &Lifeline, base: &Snapshot, plan: &Plan) -> Result<()> {
    let port = format!("{}/tcp", plan.extra);
    let wf = one_node(lab, plan.host, "fw", MODULE, allow(Some(&port)))?;
    let g = run_guarded(lab, life, &wf, "fw", lab.sudo_secret(plan.host), None)?;
    lab.checks.check(
        g.succeeded(),
        format!("the step succeeded: {}", g.summary()),
    );
    lab.checks.check(
        g.unit.is_some() && g.disarmed(),
        format!(
            "the guard was armed ({}) and cancelled after a new sign-in",
            g.unit.as_deref().unwrap_or("no timer seen")
        ),
    );
    let now = Snapshot::read(life)?;
    lab.checks.check(
        now.timers.is_empty(),
        format!("no guard timer is left ({:?})", now.timers),
    );
    let unit = g.unit.clone().unwrap_or_default();
    lab.checks.check(
        unit.is_empty() || !now.guard_files.iter().any(|f| f.starts_with(&unit)),
        "the guard folder of this run is gone",
    );
    // A zone that exists only at runtime has no permanent listing to change.
    let listings: Vec<String> = now
        .zones
        .iter()
        .filter(|(_, entries)| !entries.iter().any(|e| e.starts_with("Error")))
        .map(|((m, z), _)| format!("{m} {z}"))
        .collect();
    let with = now.zones_with_port(&port);
    let missing: Vec<&String> = listings.iter().filter(|l| !with.contains(l)).collect();
    lab.checks.check(
        missing.is_empty(),
        format!(
            "{port} is allowed in all {} zone listing(s), runtime and permanent (missing: {missing:?})",
            listings.len()
        ),
    );

    println!("  the node again with its original settings (allow empty):");
    let wf = one_node(lab, plan.host, "fw", MODULE, allow(None))?;
    let g = run_guarded(lab, life, &wf, "fw", lab.sudo_secret(plan.host), None)?;
    lab.checks.check(
        g.succeeded(),
        format!("the step succeeded: {}", g.summary()),
    );
    println!(
        "  note: the module only ever adds ports, so its original settings leave {port} open; the probe takes it away with the commands rollback.dnf.sh would use:"
    );
    let cmds = Snapshot::read(life)?.leftovers(base, &[plan.extra]);
    run_cleanup(lab, life, &cmds)?;
    let now = Snapshot::read(life)?;
    same_as_baseline(lab, &now, base, "the host is back in its baseline state");
    Ok(())
}
