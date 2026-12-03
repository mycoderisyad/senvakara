//! Checks 1-7 and 12: the run engine on two hosts (parallel and serial
//! runs, a failure that skips what waits for it, failure edges, retry, a
//! time limit) and the clean-up of the probe folder.

use anyhow::Result;
use senvakara_app::workflow::{FailureKind, When};
use senvakara_app::{RunMode, RunStatus, StepStatus};

use crate::graphs::{after, graph, mark, script, DIR};
use crate::lab::{Lab, Outcome};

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

pub(crate) fn survey(lab: &mut Lab) -> Result<()> {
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

pub(crate) fn parallel_hosts(lab: &mut Lab) -> Result<()> {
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
pub(crate) fn failure_skips(lab: &mut Lab) -> Result<(String, Outcome)> {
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

pub(crate) fn failure_edge(lab: &mut Lab) -> Result<()> {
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

pub(crate) fn retry_failed(lab: &mut Lab, id: &str, earlier: &Outcome) -> Result<()> {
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

pub(crate) fn time_limit(lab: &mut Lab) -> Result<()> {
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

pub(crate) fn clean_up(lab: &mut Lab) -> Result<()> {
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
