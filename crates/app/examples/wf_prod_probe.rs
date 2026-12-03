//! Real-host check of the WF-PROD run engine on two throw-away test hosts.
//!
//! Signs in to the hosts named `vps-test-*` in Hosts and, in order: surveys
//! them (read-only), runs hosts in parallel and one at a time, a failure that
//! skips what waits for it, a failure edge with continue-on-error, retry of
//! the failed nodes, a per-node time limit, and a clean-up (checks 1-7). Then:
//!
//! 8. a dry run changes nothing on the host, and its verdicts are right;
//! 9. preflight passes a healthy workflow and blocks a bundled module on a
//!    system it does not support, and a dry run of that reports `unsupported`;
//! 10. the runs of check 8 read back through the run history API, a step's
//!     log in pieces;
//! 11. a secret setting is masked in all its encodings in a real run, in the
//!     API log and in the log file (Debian or Ubuntu host and a sudo password
//!     needed; skipped otherwise);
//! 12. clean-up again.
//!
//! Every script touches nothing outside `/tmp/sv-prod-probe` on the host, and
//! the clean-ups remove that folder. Check 11 runs no module script of its
//! own: Valkey's scripts are replaced by ones that only echo.
//!
//! The probe never starts the app on the owner's data folder: it copies the
//! app database (and its WAL files) to a scratch folder under the temp
//! directory, starts `App` there and deletes the folder at the end. Sign-in
//! uses the credentials already saved in Credential Manager; no host is
//! deleted (that would delete them). Check 11 stores one random secret in
//! Credential Manager and deletes it again, also when a check fails. Its sudo
//! password is `SV_PROBE_SUDO_PASSWORD` if set, else the sign-in password
//! saved for that host. It exits non-zero if any check fails.
//!
//! Run: cargo run -p senvakara-app --example wf_prod_probe
//! Seed: cargo run -p senvakara-app --example wf_prod_probe -- seed <folder>
//!   copies the database into a new folder, saves one "Probe demo" workflow
//!   and exits; nothing runs, no host is contacted, the folder is kept (start
//!   the app on it with `SENVAKARA_DATA_DIR=<folder>`).
//! Modules: cargo run -p senvakara-app --example wf_prod_probe -- modules
//!   <os-id> <dry|run|remove> <module id>... [--set module.param=value]...
//!   dry-runs, runs or removes bundled modules, chained in the given order
//!   with their default settings, on the `vps-test-*` host that reports that
//!   system (see `wf_prod_probe/modules.rs`).
//! Phase 5: cargo run -p senvakara-app --example wf_prod_probe -- phase5
//!   needs one Ubuntu and one Fedora test host (found by their os id) and the
//!   sudo password in `SV_PROBE_SUDO_PASSWORD`. Checks node states with
//!   details, root-only details on demand, outputs and inputs across hosts and
//!   the Copy files node; installs and removes nothing; prints `== N. title`
//!   lines and exits non-zero when a check fails.
//! Guard: cargo run -p senvakara-app --example wf_prod_probe -- guard <os-id>
//!   proves the anti-lockout guard (ADR-031) on the `vps-test-*` host that
//!   reports that system: firewalld and an SSH port move are rolled back by
//!   the host itself when Senvakara's new sign-in is sabotaged, and the host
//!   ends in its baseline state (see `wf_prod_probe/guard.rs`). It changes the
//!   host's firewall and sshd: throw-away hosts only.

#[path = "wf_prod_probe/copy.rs"]
mod copy;
#[path = "wf_prod_probe/details.rs"]
mod details;
#[path = "wf_prod_probe/dry_run.rs"]
mod dry_run;
#[path = "wf_prod_probe/engine.rs"]
mod engine;
#[path = "wf_prod_probe/flow.rs"]
mod flow;
#[path = "wf_prod_probe/forms.rs"]
mod forms;
#[path = "wf_prod_probe/graphs.rs"]
mod graphs;
#[path = "wf_prod_probe/guard.rs"]
mod guard;
#[path = "wf_prod_probe/guard_fw.rs"]
mod guard_fw;
#[path = "wf_prod_probe/guard_run.rs"]
mod guard_run;
#[path = "wf_prod_probe/guard_ssh.rs"]
mod guard_ssh;
#[path = "wf_prod_probe/history.rs"]
mod history;
#[path = "wf_prod_probe/host_state.rs"]
mod host_state;
#[path = "wf_prod_probe/lab.rs"]
mod lab;
#[path = "wf_prod_probe/lifeline.rs"]
mod lifeline;
#[path = "wf_prod_probe/modules.rs"]
mod modules;
#[path = "wf_prod_probe/phase5.rs"]
mod phase5;
#[path = "wf_prod_probe/preflight.rs"]
mod preflight;
#[path = "wf_prod_probe/redaction.rs"]
mod redaction;
#[path = "wf_prod_probe/seed.rs"]
mod seed;

use anyhow::{bail, Result};

use lab::Lab;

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

/// `modules <os-id> <dry|run|remove> <module id>...`: one chained workflow of
/// bundled modules on one test host, on a scratch copy of the database.
fn modules_mode(args: impl Iterator<Item = String>) -> Result<()> {
    let request = modules::parse(args)?;
    let scratch =
        std::env::temp_dir().join(format!("senvakara-wf-prod-probe-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    let mut lab = match Lab::start_with(&scratch, 1) {
        Ok(lab) => lab,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&scratch);
            return Err(e);
        }
    };
    let result = modules::run(&mut lab, &request);
    let failed = lab.checks.failed;
    let Lab { backend, app, .. } = lab;
    drop(app);
    backend.shutdown_background();
    remove_scratch(&scratch);
    result?;
    if failed > 0 {
        bail!("{failed} check(s) failed");
    }
    println!("== done");
    Ok(())
}

/// `phase5`: the Phase 5 backend on the Ubuntu and the Fedora test host.
fn phase5_mode() -> Result<()> {
    let scratch =
        std::env::temp_dir().join(format!("senvakara-wf-prod-probe-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    let mut lab = match Lab::start(&scratch) {
        Ok(lab) => lab,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&scratch);
            return Err(e);
        }
    };
    let result = phase5::run(&mut lab);
    let Lab { backend, app, .. } = lab;
    drop(app);
    backend.shutdown_background();
    remove_scratch(&scratch);
    result
}

/// `guard <os-id>`: the anti-lockout guard on one test host.
fn guard_mode(mut args: impl Iterator<Item = String>) -> Result<()> {
    let Some(os_id) = args.next() else {
        bail!("usage: wf_prod_probe guard <os-id>");
    };
    let scratch =
        std::env::temp_dir().join(format!("senvakara-wf-prod-probe-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    let mut lab = match Lab::start_with(&scratch, 1) {
        Ok(lab) => lab,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&scratch);
            return Err(e);
        }
    };
    let result = guard::run(&mut lab, &os_id);
    let failed = lab.checks.failed;
    let Lab { backend, app, .. } = lab;
    drop(app);
    backend.shutdown_background();
    remove_scratch(&scratch);
    result?;
    if failed > 0 {
        bail!("{failed} check(s) failed");
    }
    println!("== all guard checks passed");
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("seed") => {
            let Some(folder) = args.next() else {
                bail!("usage: wf_prod_probe seed <folder>");
            };
            return seed::seed(std::path::Path::new(&folder));
        }
        Some("modules") => return modules_mode(args),
        Some("phase5") => return phase5_mode(),
        Some("guard") => return guard_mode(args),
        _ => {}
    }
    let scratch =
        std::env::temp_dir().join(format!("senvakara-wf-prod-probe-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    println!("== 0. safety: scratch data folder, test hosts only");
    let mut lab = match Lab::start(&scratch) {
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

    scenario(&mut lab, "1. survey (read-only)", engine::survey);
    scenario(&mut lab, "2. parallel hosts", engine::parallel_hosts);
    let failed = scenario(
        &mut lab,
        "3. a failure skips what waits for it",
        engine::failure_skips,
    );
    scenario(
        &mut lab,
        "4. failure edge and continue_on_error",
        engine::failure_edge,
    );
    match failed {
        Some((id, earlier)) => {
            scenario(&mut lab, "5. retry failed", |l| {
                engine::retry_failed(l, &id, &earlier)
            });
        }
        None => lab
            .checks
            .check(false, "no failed run from step 3 to retry"),
    }
    scenario(&mut lab, "6. per-node time limit", engine::time_limit);
    scenario(&mut lab, "7. clean up", engine::clean_up);

    let dry = scenario(
        &mut lab,
        "8. a dry run changes nothing",
        dry_run::dry_run_changes_nothing,
    );
    scenario(&mut lab, "9. preflight", preflight::preflight);
    match dry {
        Some(runs) => {
            scenario(&mut lab, "10. run history", |l| {
                history::run_history(l, &runs)
            });
        }
        None => lab.checks.check(false, "no runs from step 8 to read back"),
    }
    scenario(
        &mut lab,
        "11. a secret is masked in every encoding",
        redaction::redaction,
    );
    scenario(&mut lab, "12. clean up again", engine::clean_up);

    let failed = lab.checks.failed;
    let Lab { backend, app, .. } = lab;
    drop(app);
    backend.shutdown_background();
    remove_scratch(&scratch);
    if failed > 0 {
        bail!("{failed} check(s) failed");
    }
    println!("== all checks passed");
    Ok(())
}

/// Deletes the scratch data folder. It holds a copy of the app database, so
/// it must not stay behind; the runtime may need a moment to let go of it.
fn remove_scratch(scratch: &std::path::Path) {
    let mut last = None;
    for _ in 0..40 {
        match std::fs::remove_dir_all(scratch) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => last = Some(e),
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    if let Some(e) = last {
        println!("could not delete {}: {e}", scratch.display());
    }
}
