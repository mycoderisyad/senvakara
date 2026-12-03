//! Check 9: preflight reports a healthy workflow, and blocks a bundled
//! module on a system it does not support; a dry run of that workflow
//! reports `unsupported` and never runs the module.

use anyhow::{Context, Result};
use senvakara_app::{
    catalog, DryVerdict, PreflightLevel, PreflightReport, RunMode, RunStatus, StepStatus,
};

use crate::graphs::{grant_all, graph, node, script};
use crate::lab::Lab;

/// A bundled module for Debian and Ubuntu only (its `os` list), with no
/// required setting. It is never started in a normal run.
const DEBIAN_ONLY: &str = "networking.firewall";

fn show(report: &PreflightReport) {
    for item in &report.items {
        println!("    {:?} {}: {}", item.level, item.code, item.message);
    }
    if report.items.is_empty() {
        println!("    (no findings)");
    }
}

fn count(report: &PreflightReport, level: PreflightLevel) -> usize {
    report.items.iter().filter(|i| i.level == level).count()
}

pub(crate) fn preflight(lab: &mut Lab) -> Result<()> {
    healthy(lab)?;
    unsupported(lab)
}

fn healthy(lab: &mut Lab) -> Result<()> {
    let wf = graph(
        &lab.host_ids(),
        vec![
            (0, script("ok0", "echo fine\n")),
            (1, script("ok1", "echo fine\n")),
        ],
        Vec::new(),
    );
    let id = lab.save("probe preflight healthy", &wf)?;
    let report = lab.preflight(&id, RunMode::Full, None)?;
    show(&report);
    lab.checks.check(
        report.can_run && count(&report, PreflightLevel::Blocker) == 0,
        format!(
            "a healthy workflow on both hosts can run, no blockers ({} warnings, {} infos)",
            count(&report, PreflightLevel::Warning),
            count(&report, PreflightLevel::Info)
        ),
    );
    Ok(())
}

fn unsupported(lab: &mut Lab) -> Result<()> {
    let Some(fedora) = lab.host_with_os(|id| id == "fedora")? else {
        lab.checks
            .skip("no test host reports ID=fedora in /etc/os-release");
        return Ok(());
    };
    let name = catalog()
        .get(DEBIAN_ONLY)
        .map(|m| m.manifest.name.clone())
        .context("the firewall module is not in the catalog")?;
    let mut wf = graph(
        &[lab.hosts[fedora].as_str()],
        vec![(0, node("fw", DEBIAN_ONLY))],
        Vec::new(),
    );
    grant_all(&mut wf);
    let id = lab.save("probe preflight unsupported", &wf)?;
    let sudo = lab.sudo_secret(fedora);

    let report = lab.preflight(&id, RunMode::Full, Some(sudo.clone()))?;
    show(&report);
    let named = report.items.iter().any(|i| {
        i.level == PreflightLevel::Blocker
            && i.code == "unsupported_os"
            && i.message.contains(&name)
    });
    lab.checks.check(
        named && !report.can_run,
        format!("{name} on the Fedora host: a blocker names the module, can_run is false"),
    );

    // Dry run only: the module itself is never started on the Fedora host.
    let out = lab.run_as(&id, RunMode::DryRun, None, Some(sudo))?;
    lab.checks.check(
        out.status == RunStatus::Succeeded && out.status_of("fw") == Some(StepStatus::Succeeded),
        "the dry run did not fail",
    );
    lab.checks.check(
        out.verdict_of("fw") == Some(DryVerdict::Unsupported),
        "its verdict is unsupported",
    );
    let detail = lab.app.workflow_run_detail(&out.run_id)?;
    let sent = detail
        .steps
        .iter()
        .find(|s| s.node_id.as_deref() == Some("fw"))
        .and_then(|s| s.script_sha256.clone());
    lab.checks.check(
        sent.is_none(),
        "the run record holds no script for it (nothing was sent)",
    );
    Ok(())
}
