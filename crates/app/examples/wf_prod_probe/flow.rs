//! Check 3: outputs printed by a node on one host reach a node on another
//! host as inputs, also in a run of that node alone; a missing output stops
//! the node before its script runs.

use anyhow::{Context, Result};
use senvakara_app::workflow::{FailureKind, When, Workflow};
use senvakara_app::{RunMode, RunStatus, StepStatus};

use crate::graphs::{after, graph, script, DIR};
use crate::history::read_log;
use crate::lab::{Lab, Outcome};
use crate::phase5::Pair;

/// Node A's script: prints two outputs and leaves a file.
pub(crate) const A_APPLY: &str = "mkdir -p /tmp/sv-prod-probe \
&& echo \"SV_OUT token probe-$(hostname)-$$\" \
&& echo \"SV_OUT path /tmp/sv-prod-probe/a.txt\" \
&& echo payload-from-a > /tmp/sv-prod-probe/a.txt\n";

/// Node B's script: stores the token it got and says which path it got.
const B_APPLY: &str = "mkdir -p /tmp/sv-prod-probe \
&& printf '%s\\n' \"$SV_IN_TOKEN\" > /tmp/sv-prod-probe/got-token \
&& echo \"got $SV_IN_PATH\"\n";

/// A on Ubuntu (`h0`), B on Fedora (`h1`) after A, B reading `token_from`
/// as its token and `A.path` as its path.
fn graph_ab(lab: &Lab, pair: Pair, b_apply: &str, token_from: &str) -> Workflow {
    let mut b = script("B", b_apply);
    b.inputs.insert("token".into(), token_from.into());
    b.inputs.insert("path".into(), "A.path".into());
    graph(
        &pair.ids(lab),
        vec![(0, script("A", A_APPLY)), (1, b)],
        vec![after("A", "B", When::Success)],
    )
}

/// The value `node` printed as `key` in the run.
pub(crate) fn output(lab: &Lab, run: &Outcome, node: &str, key: &str) -> Result<Option<String>> {
    Ok(lab
        .app
        .workflow_run_outputs(&run.run_id)?
        .into_iter()
        .find(|o| o.node_id == node && o.key == key)
        .map(|o| o.value))
}

/// The whole log of `node` in the run.
pub(crate) fn log_of(lab: &Lab, run: &Outcome, node: &str) -> Result<String> {
    let ordinal = step_ordinal(lab, run, node)?;
    Ok(read_log(lab, &run.run_id, ordinal, 256 * 1024)?.0)
}

fn step_ordinal(lab: &Lab, run: &Outcome, node: &str) -> Result<usize> {
    lab.app
        .workflow_run_detail(&run.run_id)?
        .steps
        .iter()
        .find(|s| s.node_id.as_deref() == Some(node))
        .map(|s| s.ordinal)
        .with_context(|| format!("no step of {node} in the run"))
}

/// The closing sentence of `node`'s step (why it failed).
pub(crate) fn step_detail(lab: &Lab, run: &Outcome, node: &str) -> Result<String> {
    Ok(lab
        .app
        .workflow_run_detail(&run.run_id)?
        .steps
        .into_iter()
        .find(|s| s.node_id.as_deref() == Some(node))
        .and_then(|s| s.detail)
        .unwrap_or_default())
}

pub(crate) fn outputs_and_inputs(lab: &mut Lab, pair: Pair) -> Result<()> {
    lab.exec(pair.ubuntu, &format!("rm -rf {DIR}"))?;
    lab.exec(pair.fedora, &format!("rm -rf {DIR}"))?;
    let id = lab.save(
        "probe phase5 outputs",
        &graph_ab(lab, pair, B_APPLY, "A.token"),
    )?;
    let run = lab.run(&id, RunMode::Full, None)?;
    lab.checks.check(
        run.status == RunStatus::Succeeded
            && run.status_of("A") == Some(StepStatus::Succeeded)
            && run.status_of("B") == Some(StepStatus::Succeeded),
        "both steps succeeded",
    );
    let token = output(lab, &run, "A", "token")?.unwrap_or_default();
    let path = output(lab, &run, "A", "path")?;
    lab.checks.check(
        token.starts_with("probe-") && path.as_deref() == Some("/tmp/sv-prod-probe/a.txt"),
        format!("workflow_run_outputs lists A's token {token:?} and path {path:?}"),
    );
    let log_a = log_of(lab, &run, "A")?;
    lab.checks.check(
        !token.is_empty() && log_a.contains(&token) && log_a.contains("/tmp/sv-prod-probe/a.txt"),
        "A's log shows the same values",
    );
    let log_b = log_of(lab, &run, "B")?;
    lab.checks.check(
        log_b.contains("got /tmp/sv-prod-probe/a.txt"),
        "B's log shows the path it got",
    );
    let got = lab.exec(pair.fedora, &format!("cat {DIR}/got-token"))?;
    lab.checks.check(
        got == format!("{token}\n"),
        format!("got-token on Fedora holds exactly A's token ({got:?})"),
    );

    // B alone, from A's outputs of the run above.
    lab.exec(pair.fedora, &format!("rm -f {DIR}/got-token"))?;
    let only = lab.run(&id, RunMode::Only("B".into()), None)?;
    let again = lab.exec(pair.fedora, &format!("cat {DIR}/got-token"))?;
    lab.checks.check(
        only.status_of("B") == Some(StepStatus::Succeeded)
            && !only.started("A")
            && again == format!("{token}\n"),
        "an Only(B) run succeeds with A's outputs from the earlier run",
    );

    // B asks for an output A never prints: stopped before its script runs.
    let missing = graph_ab(lab, pair, &format!("echo x > {DIR}/ran-nope\n"), "A.nope");
    let id = lab.save("probe phase5 missing output", &missing)?;
    let out = lab.run(&id, RunMode::Full, None)?;
    let failed = out.last("B");
    lab.checks.check(
        failed.is_some_and(|s| {
            s.status == StepStatus::Failed && s.kind == Some(FailureKind::Precondition)
        }),
        "B fails with failure kind precondition",
    );
    let why = step_detail(lab, &out, "B")?;
    println!("    {why}");
    lab.checks.check(
        why.contains("from A") && why.contains("nope"),
        "the message names the node and the key",
    );
    let ran = lab.exec(
        pair.fedora,
        &format!("[ -e {DIR}/ran-nope ] && echo there || echo absent"),
    )?;
    lab.checks.check(
        ran.trim() == "absent",
        "B's script did not run (no new file)",
    );
    Ok(())
}
