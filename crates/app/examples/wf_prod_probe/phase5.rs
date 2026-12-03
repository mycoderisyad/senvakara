//! `phase5` mode: the Phase 5 backend on the two real test hosts (one
//! Ubuntu, one Fedora): node states with details, root-only details on
//! demand, outputs and inputs across hosts, and the Copy files node.
//!
//! Nothing is installed or removed: the bundled modules are only read (their
//! services are already running), and every script touches
//! `/tmp/sv-prod-probe` alone, which the last step deletes on both hosts,
//! also when a check fails.

use anyhow::{bail, Context, Result};

use crate::graphs::DIR;
use crate::lab::Lab;
use crate::{copy, details, flow, scenario};

/// The two test hosts of this mode, as indexes into [`Lab::hosts`].
#[derive(Clone, Copy)]
pub(crate) struct Pair {
    pub ubuntu: usize,
    pub fedora: usize,
}

impl Pair {
    /// Both hosts in graph order: anchor `h0` is Ubuntu, `h1` is Fedora.
    pub fn ids<'a>(&self, lab: &'a Lab) -> [&'a str; 2] {
        [
            lab.hosts[self.ubuntu].as_str(),
            lab.hosts[self.fedora].as_str(),
        ]
    }
}

/// Finds the Ubuntu and the Fedora host by the `ID` in `/etc/os-release`.
fn find_hosts(lab: &Lab) -> Result<Pair> {
    let ubuntu = lab
        .host_with_os(|id| id == "ubuntu")?
        .context("no test host reports ID=ubuntu")?;
    let fedora = lab
        .host_with_os(|id| id == "fedora")?
        .context("no test host reports ID=fedora")?;
    Ok(Pair { ubuntu, fedora })
}

/// Removes the probe folder on both hosts and checks that it is gone.
fn clean_up(lab: &mut Lab, pair: Pair) -> Result<()> {
    for (name, host) in [("Ubuntu", pair.ubuntu), ("Fedora", pair.fedora)] {
        lab.exec(host, &format!("rm -rf {DIR}"))?;
        let gone = lab.exec(host, &format!("[ -e {DIR} ] && echo there || echo gone"))?;
        lab.checks.check(
            gone.trim() == "gone",
            format!("probe folder removed on the {name} host"),
        );
    }
    Ok(())
}

pub(crate) fn run(lab: &mut Lab) -> Result<()> {
    println!("== 0. safety: scratch data folder, test hosts only");
    let pair = find_hosts(lab)?;
    lab.checks.check(
        true,
        format!(
            "Ubuntu host and Fedora host found among {} test hosts, data folder is scratch",
            lab.hosts.len()
        ),
    );
    scenario(lab, "1. node states with details", |l| {
        details::node_states(l, pair)
    });
    scenario(lab, "2. root-only details on demand", |l| {
        details::root_details(l, pair)
    });
    scenario(lab, "3. outputs and inputs across hosts", |l| {
        flow::outputs_and_inputs(l, pair)
    });
    scenario(lab, "4. copy files between hosts", |l| {
        copy::copy_files(l, pair)
    });
    println!("== 5. clean up");
    if let Err(e) = clean_up(lab, pair) {
        lab.checks.check(false, format!("clean-up stopped: {e:#}"));
    }
    let failed = lab.checks.failed;
    if failed > 0 {
        bail!("{failed} check(s) failed");
    }
    println!("== all phase 5 checks passed");
    Ok(())
}
