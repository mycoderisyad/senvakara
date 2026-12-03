//! `guard <os-id>` mode: proves on one throw-away Fedora-family test host
//! (SELinux, firewalld, sshd on 22, signed in with a key) that the
//! anti-lockout guard of ADR-031 really restores the host.
//!
//! 0. baseline, read-only, through a lifeline (see `lifeline.rs`);
//! 1. firewall: Senvakara's new sign-in is sabotaged, the host's own timer
//!    rolls firewalld back to the baseline;
//! 2. firewall happy path, then the port it added taken away again;
//! 3. SSH moved to 2222 (SELinux label, firewalld, Hosts in the scratch
//!    database follow);
//! 4. SSH moved to 2223 with the new sign-in sabotaged: back on 2222;
//! 5. SSH back on 22 with the baseline drop-in, leftovers taken away;
//! 6. the whole host compared with the baseline, with a loud block of
//!    manual commands when it differs.
//!
//! Nothing touches the owner's database: the app runs on a scratch copy, so
//! Hosts there follows the port moves while the owner's entry stays on 22.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Context, Result};
use senvakara_app::catalog;
use serde_json::Value;

use crate::graphs::{grant_all, graph, node};
use crate::guard_fw;
use crate::guard_ssh::{self, BLOCKED, MOVED};
use crate::host_state::Snapshot;
use crate::lab::Lab;
use crate::lifeline::{print_recovery, Lifeline, DROP_IN, TABLE};
use crate::scenario;

/// The port SSH starts and ends on.
pub(crate) const SSH_PORT: u16 = 22;
/// Ports the firewall scenarios may add; the first one no zone allows yet.
const EXTRA_PORTS: [u16; 4] = [8080, 8081, 18080, 28080];

/// The settings of `security.ssh_hardening` the baseline drop-in shows.
#[derive(Clone)]
pub(crate) struct SshBase {
    root_login: String,
    no_passwords: bool,
    /// The drop-in's own `Port` line, when it has one.
    pub port_line: Option<u16>,
}

impl SshBase {
    /// Reads the settings back from the drop-in; `None` unless the module
    /// would write exactly this text for them.
    fn from_drop_in(text: &str) -> Option<SshBase> {
        let value = |key: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(key))
                .map(|v| v.trim().to_string())
        };
        let base = SshBase {
            root_login: value("PermitRootLogin ")?,
            no_passwords: value("PasswordAuthentication ").as_deref() == Some("no"),
            port_line: value("Port ").and_then(|p| p.parse().ok()),
        };
        (base.render(base.port_line) == text.trim_end()).then_some(base)
    }

    /// The drop-in `apply.dnf.sh` writes for these settings and `port`.
    pub fn render(&self, port: Option<u16>) -> String {
        let mut lines =
            vec!["# Written by Senvakara (SSH hardening node). Change it there.".to_string()];
        if let Some(p) = port {
            lines.push(format!("Port {p}"));
        }
        lines.push(format!("PermitRootLogin {}", self.root_login));
        if self.no_passwords {
            lines.push("PasswordAuthentication no".into());
            lines.push("KbdInteractiveAuthentication no".into());
        }
        lines.push("PermitEmptyPasswords no".into());
        lines.join("\n")
    }

    /// The node settings: these, with `port` when given.
    pub fn params(&self, port: Option<u16>) -> BTreeMap<String, Value> {
        let mut p = BTreeMap::new();
        p.insert("disable_passwords".into(), Value::Bool(self.no_passwords));
        p.insert(
            "permit_root_login".into(),
            Value::String(self.root_login.clone()),
        );
        if let Some(port) = port {
            p.insert("port".into(), Value::from(i64::from(port)));
        }
        p
    }
}

/// What the baseline allows the scenarios to do.
pub(crate) struct Plan {
    pub host: usize,
    /// The port (tcp) scenarios 1 and 2 allow.
    pub extra: u16,
    pub fw_secs: u32,
    pub ssh_secs: u32,
    /// `None`: the SSH scenarios cannot run safely on this baseline.
    pub ssh: Option<SshBase>,
}

/// Saves a workflow of one `module` node `id` on test host `host`.
pub(crate) fn one_node(
    lab: &Lab,
    host: usize,
    id: &str,
    module: &str,
    params: BTreeMap<String, Value>,
) -> Result<String> {
    let mut n = node(id, module);
    n.params = params;
    let mut wf = graph(&[lab.hosts[host].as_str()], vec![(0, n)], vec![]);
    grant_all(&mut wf);
    lab.save(&format!("guard probe {module}"), &wf)
}

/// Runs `cmds` as root through the lifeline, one check per command.
pub(crate) fn run_cleanup(lab: &mut Lab, life: &Lifeline, cmds: &[String]) -> Result<()> {
    if cmds.is_empty() {
        println!("    nothing to take away");
    }
    for cmd in cmds {
        let (code, out) = life.sh(cmd, 120)?;
        lab.checks.check(
            code == 0,
            format!("ran `{cmd}` (exit {code}) {}", out.trim()),
        );
    }
    Ok(())
}

fn rollback_secs(module: &str) -> Result<u32> {
    Ok(catalog()
        .get(module)
        .and_then(|m| m.manifest.guard.as_ref())
        .with_context(|| format!("{module} is not a guarded module"))?
        .rollback_secs)
}

/// Scenario 0: reads and prints the baseline and decides what may run.
fn baseline(lab: &mut Lab, life: &Lifeline, host: usize) -> Result<(Snapshot, Plan)> {
    println!(
        "  {} lifelines open (unpooled, never used by a run); signed in as root: {}",
        life.alive(),
        if life.is_root() { "yes" } else { "no, sudo" }
    );
    if std::env::var_os("SV_PROBE_SUDO_PASSWORD").is_none() {
        println!(
            "  SV_PROBE_SUDO_PASSWORD is not set: runs use the saved sign-in password, if any"
        );
    }
    let base = Snapshot::read(life)?;
    base.print();
    print!("  SELinux: {}", life.text("getenforce 2>&1")?);
    print_recovery(base.drop_in.as_deref());

    let hosts = guard_ssh::hosts_port(lab, host)?;
    if hosts != SSH_PORT || base.listen != BTreeSet::from([SSH_PORT]) {
        bail!(
            "the probe expects sshd on port {SSH_PORT} only and Hosts on {SSH_PORT}; Hosts says {hosts}, sshd listens on {:?}",
            base.listen
        );
    }
    lab.checks.check(
        true,
        format!("sshd listens on {SSH_PORT} only, as Hosts says"),
    );
    if !base.timers.is_empty() {
        bail!("a guard timer is already armed: {:?}", base.timers);
    }
    lab.checks.check(true, "no sv-guard-* timer is armed");
    if base.sabotage {
        bail!("nft table inet {TABLE} is still there from an earlier probe: wait for it to expire or delete it");
    }
    if life
        .text("command -v nft || echo missing")?
        .contains("missing")
    {
        bail!("nft is missing on the host, so new SSH connections cannot be blocked");
    }
    if base.zones.is_empty() || base.ssh_zones().is_empty() {
        bail!("firewalld lists no zone that allows SSH: is firewalld running?");
    }
    lab.checks.check(
        true,
        format!(
            "firewalld: {} zone listing(s), SSH allowed in {}",
            base.zones.len(),
            base.ssh_zones().len()
        ),
    );
    let extra = EXTRA_PORTS
        .into_iter()
        .find(|p| base.zones_with_port(&format!("{p}/tcp")).is_empty())
        .context("every candidate extra port is already allowed")?;
    println!("  the firewall scenarios use {extra}/tcp, which no zone allows yet");

    let mut ssh = base.drop_in.as_deref().and_then(SshBase::from_drop_in);
    lab.checks.check(
        ssh.is_some(),
        format!("{DROP_IN} is exactly what security.ssh_hardening writes, so its settings can be restored (else scenarios 3-5 are skipped)"),
    );
    let busy = life.text(&format!(
        "ss -Hltn '( sport = :{MOVED} or sport = :{BLOCKED} )'"
    ))?;
    if !busy.trim().is_empty() {
        lab.checks.check(
            false,
            format!(
                "port {MOVED} or {BLOCKED} is in use; scenarios 3-5 are skipped: {}",
                busy.trim()
            ),
        );
        ssh = None;
    }
    let plan = Plan {
        host,
        extra,
        fw_secs: rollback_secs("networking.firewall")?,
        ssh_secs: rollback_secs("security.ssh_hardening")?,
        ssh,
    };
    Ok((base, plan))
}

/// Scenario 6: the host against the baseline; on any difference a loud
/// block with the commands that finish the restore (printed, not run).
fn final_state(lab: &mut Lab, life: &Lifeline, base: &Snapshot, plan: &Plan) {
    println!("== 6. final state against the baseline");
    let now = match Snapshot::read(life) {
        Ok(now) => now,
        Err(e) => {
            lab.checks
                .check(false, format!("the host could not be read: {e:#}"));
            print_recovery(base.drop_in.as_deref());
            return;
        }
    };
    let diffs = now.differences(base);
    for d in &diffs {
        println!("    differs: {d}");
    }
    lab.checks.check(
        diffs.is_empty(),
        "the host equals the baseline (firewalld, sshd, SELinux labels, guard state, drop-in)",
    );
    lab.checks
        .check(!now.sabotage, format!("no nft table inet {TABLE} is left"));
    let fresh = life.new_sign_in(Some(SSH_PORT), 30);
    lab.checks.check(
        fresh.is_ok(),
        format!(
            "a brand-new connection to port {SSH_PORT} signs in{}",
            fresh
                .as_ref()
                .err()
                .map_or(String::new(), |e| format!(": FAILED ({e:#})"))
        ),
    );
    println!("  lifelines still open: {}", life.alive());
    if diffs.is_empty() && !now.sabotage && fresh.is_ok() {
        return;
    }
    println!();
    println!("  !!!!!!!!!!!!!!!! THE HOST IS NOT BACK IN ITS BASELINE STATE !!!!!!!!!!!!!!!!");
    println!("  As root, through a lifeline shell or the provider console, in this order:");
    if now.sabotage {
        println!("  nft delete table inet {TABLE}");
    }
    if !now.timers.is_empty() {
        println!("  # a guard timer is still armed; the host restores by itself when it fires:");
        println!("  systemctl list-timers --all 'sv-guard-*'   # wait for it, then read this block again");
    }
    if now.drop_in != base.drop_in {
        match &base.drop_in {
            Some(text) => {
                println!("  cat > {DROP_IN} <<'EOF'\n{text}\nEOF");
            }
            None => println!("  rm -f {DROP_IN}"),
        }
        println!("  restorecon -v {DROP_IN}; sshd -t && systemctl reload sshd");
    }
    if now.main_ports != base.main_ports {
        println!(
            "  # /etc/ssh/sshd_config port lines were {:?}, now {:?}: put them back by hand",
            base.main_ports, now.main_ports
        );
    }
    let cmds = now.leftovers(base, &[plan.extra, MOVED, BLOCKED, SSH_PORT]);
    if !cmds.is_empty() {
        println!("  # only after a NEW sign-in on port {SSH_PORT} works:");
        for cmd in &cmds {
            println!("  {cmd}");
        }
    }
    println!(
        "  # The owner's real Hosts entry says port {SSH_PORT}; sshd listens on {:?}.",
        now.listen
    );
    println!("  !!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!");
}

fn scenarios(lab: &mut Lab, life: &Lifeline, host: usize) -> Result<()> {
    let (base, plan) = baseline(lab, life, host)?;
    scenario(
        lab,
        "1. firewall rollback when the new sign-in fails",
        |l| guard_fw::rollback(l, life, &base, &plan),
    );
    scenario(
        lab,
        "2. firewall happy path, then back to the baseline",
        |l| guard_fw::happy(l, life, &base, &plan),
    );
    if let Some(ssh) = &plan.ssh {
        let moved = scenario(lab, "3. SSH port move to 2222 with SELinux", |l| {
            guard_ssh::move_happy(l, life, &base, &plan, ssh)
        });
        if moved == Some(true) {
            scenario(lab, "4. SSH rollback when the new sign-in fails", |l| {
                guard_ssh::rollback(l, life, &plan, ssh)
            });
        } else {
            println!("== 4. SSH rollback when the new sign-in fails");
            lab.checks
                .check(false, "skipped: the host is not verified on port 2222");
        }
        scenario(lab, "5. restore SSH to port 22", |l| {
            guard_ssh::restore(l, life, &base, &plan, ssh)
        });
    }
    final_state(lab, life, &base, &plan);
    Ok(())
}

/// The whole mode on the first `vps-test-*` host whose os id is `os_id`.
pub(crate) fn run(lab: &mut Lab, os_id: &str) -> Result<()> {
    let host = lab.host_with_os(|id| id == os_id)?.with_context(|| {
        format!("no test host (vps-test-*) reports ID={os_id} in /etc/os-release")
    })?;
    println!("== 0. baseline on the {os_id} test host (read-only)");
    let life = Lifeline::open(lab, host)?;
    let result = scenarios(lab, &life, host);
    life.close();
    result
}
