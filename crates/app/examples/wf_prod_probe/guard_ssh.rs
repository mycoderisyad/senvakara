//! `guard` mode, scenarios 3 to 5: `security.ssh_hardening` (dnf variant)
//! moving sshd with SELinux and firewalld, once with its new sign-in
//! sabotaged, and back to the baseline.

use std::collections::BTreeSet;

use anyhow::{Context, Result};

use crate::guard::{one_node, run_cleanup, Plan, SshBase, SSH_PORT};
use crate::guard_run::{end_sabotage, prove_rollback, run_guarded};
use crate::host_state::Snapshot;
use crate::lab::Lab;
use crate::lifeline::Lifeline;

const MODULE: &str = "security.ssh_hardening";
/// The port scenario 3 moves sshd to.
pub(crate) const MOVED: u16 = 2222;
/// The port scenario 4 tries to move sshd to, with the new sign-in blocked.
pub(crate) const BLOCKED: u16 = 2223;

/// The SSH port of the host in the probe's scratch database.
pub(crate) fn hosts_port(lab: &Lab, host: usize) -> Result<u16> {
    let id = &lab.hosts[host];
    lab.app
        .hosts_list()?
        .into_iter()
        .find(|h| &h.id == id)
        .and_then(|h| h.ssh)
        .map(|s| s.port)
        .context("the test host has no SSH endpoint")
}

/// Drops the app's pooled connection and opens it again on the port Hosts
/// names, as an app restart would.
fn pool_on_hosts_port(lab: &mut Lab, host: usize) -> Result<()> {
    let id = lab.hosts[host].clone();
    let hosts = hosts_port(lab, host)?;
    let pooled = |lab: &Lab| lab.app.state.paths.lock().unwrap().get(&id).map(|p| p.port);
    let before = pooled(lab);
    if before.is_some_and(|p| p != hosts) {
        println!(
            "  NOTE (app): the run's pooled connection is still on port {} while Hosts says {hosts}. A run takes its session port from the pooled connection (open_host, wfrun/remote.rs) and moved_port compares the node's port with it (wfrun/host.rs), so a later move back to {} would not count as a move and the new sign-in would go to Hosts' port {hosts}. The probe reconnects the pool on Hosts' port, as an app restart would.",
            before.unwrap_or_default(),
            before.unwrap_or_default()
        );
    }
    lab.backend.block_on(lab.app.state.disconnect(&id));
    lab.exec(host, "true")?;
    let after = pooled(lab);
    lab.checks.check(
        after == Some(hosts),
        format!("the run's pooled connection uses port {after:?}, as Hosts says"),
    );
    Ok(())
}

/// Scenario 3: sshd moves to [`MOVED`]; returns whether the host is
/// verified there (scenario 4 builds on it).
pub(crate) fn move_happy(
    lab: &mut Lab,
    life: &Lifeline,
    base: &Snapshot,
    plan: &Plan,
    ssh: &SshBase,
) -> Result<bool> {
    let wf = one_node(lab, plan.host, "ssh", MODULE, ssh.params(Some(MOVED)))?;
    let g = run_guarded(lab, life, &wf, "ssh", lab.sudo_secret(plan.host), None)?;
    lab.checks.check(
        g.succeeded(),
        format!("the step succeeded: {}", g.summary()),
    );
    lab.checks.check(
        g.disarmed(),
        format!("Senvakara signed in again on {MOVED} and cancelled the rollback"),
    );
    let now = Snapshot::read(life)?;
    lab.checks.check(
        now.labels.as_ref().is_some_and(|l| l.contains(&MOVED)),
        format!(
            "semanage lists tcp {MOVED} under ssh_port_t ({:?})",
            now.labels
        ),
    );
    let tcp = format!("{MOVED}/tcp");
    let ssh_zones = base.ssh_zones();
    let missing: Vec<_> = ssh_zones
        .iter()
        // A zone whose target is ACCEPT lets every port in, so the module
        // adds nothing there (Docker's zone is one).
        .filter(|(m, z)| !now.values(m, z, "target").iter().any(|t| t == "ACCEPT"))
        .filter(|(m, z)| !now.values(m, z, "ports").contains(&tcp))
        .collect();
    lab.checks.check(
        missing.is_empty(),
        format!(
            "firewalld allows {tcp} in each of the {} listing(s) that allowed SSH, runtime and permanent (missing: {missing:?})",
            ssh_zones.len()
        ),
    );
    let only_moved = now.listen == BTreeSet::from([MOVED]);
    lab.checks.check(
        only_moved,
        format!("sshd listens on {MOVED} only ({:?})", now.listen),
    );
    lab.checks.check(
        now.timers.is_empty(),
        format!("no guard timer is left ({:?})", now.timers),
    );
    let db = hosts_port(lab, plan.host)?;
    lab.checks.check(
        db == MOVED,
        format!("the host record in the probe's scratch database now has port {db}"),
    );
    let fresh = life.new_sign_in(Some(MOVED), 30);
    lab.checks.check(
        fresh.is_ok(),
        format!(
            "a brand-new connection to port {MOVED} signs in{}",
            fresh
                .as_ref()
                .err()
                .map_or(String::new(), |e| format!(": FAILED ({e:#})"))
        ),
    );
    println!(
        "  NOTE: only the probe's scratch copy of the database says {MOVED}. The owner's real Hosts entry still says {SSH_PORT}; scenario 5 moves sshd back to {SSH_PORT}."
    );
    Ok(g.succeeded() && only_moved && fresh.is_ok())
}

/// Scenario 4: sshd is asked to move to [`BLOCKED`] while new connections
/// there are refused; the host's timer must put it back on [`MOVED`].
pub(crate) fn rollback(lab: &mut Lab, life: &Lifeline, plan: &Plan, ssh: &SshBase) -> Result<()> {
    pool_on_hosts_port(lab, plan.host)?;
    println!("  {MODULE} with port = {BLOCKED}; new connections to {BLOCKED} are refused once the guard is armed");
    let wf = one_node(lab, plan.host, "ssh", MODULE, ssh.params(Some(BLOCKED)))?;
    let sudo = lab.sudo_secret(plan.host);
    let block = (BLOCKED, plan.ssh_secs + 150);
    let mut g = run_guarded(lab, life, &wf, "ssh", sudo, Some(block))?;
    prove_rollback(
        lab,
        life,
        &g,
        BLOCKED,
        plan.ssh_secs,
        "SSH settings rolled back",
    )?;
    let now = Snapshot::read(life)?;
    lab.checks.check(
        now.listen == BTreeSet::from([MOVED]),
        format!("sshd listens on {MOVED} only again ({:?})", now.listen),
    );
    lab.checks.check(
        now.sshd_ports == [format!("port {MOVED}")],
        format!("sshd -T says {:?}", now.sshd_ports),
    );
    lab.checks.check(
        now.drop_in.as_deref() == Some(ssh.render(Some(MOVED)).as_str()),
        format!("the drop-in names Port {MOVED} again"),
    );
    lab.checks.check(
        now.labels.as_ref().is_some_and(|l| !l.contains(&BLOCKED)),
        format!("no ssh_port_t label for {BLOCKED} ({:?})", now.labels),
    );
    let left = now.zones_with_port(&format!("{BLOCKED}/tcp"));
    lab.checks.check(
        left.is_empty(),
        format!("firewalld allows {BLOCKED}/tcp nowhere ({left:?})"),
    );
    lab.checks.check(
        now.timers.is_empty(),
        format!("no guard timer is left ({:?})", now.timers),
    );
    let db = hosts_port(lab, plan.host)?;
    lab.checks.check(
        db == MOVED,
        format!("Hosts (scratch) still says {db}: the failed move was not followed"),
    );
    end_sabotage(lab, life, &mut g, MOVED)
}

/// Scenario 5: sshd back on 22 by the module, the drop-in back to the
/// baseline settings, then what the successful moves left behind (their
/// records went with the disarm) taken away. Scenario 6 compares the result
/// with the baseline.
pub(crate) fn restore(
    lab: &mut Lab,
    life: &Lifeline,
    base: &Snapshot,
    plan: &Plan,
    ssh: &SshBase,
) -> Result<()> {
    let now = Snapshot::read(life)?;
    if now.listen != BTreeSet::from([SSH_PORT]) {
        pool_on_hosts_port(lab, plan.host)?;
        let wf = one_node(lab, plan.host, "ssh", MODULE, ssh.params(Some(SSH_PORT)))?;
        let g = run_guarded(lab, life, &wf, "ssh", lab.sudo_secret(plan.host), None)?;
        lab.checks.check(
            g.succeeded() && g.disarmed(),
            format!(
                "sshd moved back to {SSH_PORT} and the rollback was cancelled: {}",
                g.summary()
            ),
        );
        let db = hosts_port(lab, plan.host)?;
        lab.checks
            .check(db == SSH_PORT, format!("Hosts (scratch) says {db} again"));
    } else {
        println!("  sshd already listens on {SSH_PORT} only: no port move needed");
    }
    if Snapshot::read(life)?.drop_in != base.drop_in {
        println!("  the node with the baseline settings, to put the drop-in back:");
        let wf = one_node(lab, plan.host, "ssh", MODULE, ssh.params(ssh.port_line))?;
        let g = run_guarded(lab, life, &wf, "ssh", lab.sudo_secret(plan.host), None)?;
        lab.checks.check(
            g.succeeded(),
            format!(
                "the drop-in is rewritten with the baseline settings: {}",
                g.summary()
            ),
        );
    }
    pool_on_hosts_port(lab, plan.host)?;
    let fresh = life.new_sign_in(Some(SSH_PORT), 30);
    let now = Snapshot::read(life)?;
    let on_22 = now.listen == BTreeSet::from([SSH_PORT]);
    lab.checks.check(
        fresh.is_ok() && on_22,
        format!(
            "sshd listens on {:?} and a brand-new connection to port {SSH_PORT} signs in{}",
            now.listen,
            fresh
                .as_ref()
                .err()
                .map_or(String::new(), |e| format!(": FAILED ({e:#})"))
        ),
    );
    if fresh.is_ok() && on_22 {
        println!("  taking away the SELinux labels and firewalld ports the successful moves added (same commands as rollback.dnf.sh):");
        let cmds = now.leftovers(base, &[MOVED, BLOCKED, SSH_PORT]);
        run_cleanup(lab, life, &cmds)?;
    }
    Ok(())
}
