//! Check 4: the Copy files node copies a file and a folder from the Ubuntu
//! host to the Fedora host, verified by SHA-256 read on both hosts.

use anyhow::Result;
use senvakara_app::workflow::{FailureKind, When, Workflow, COPY_FILES};
use senvakara_app::{DryVerdict, RunMode, RunStatus, StepStatus};
use serde_json::json;

use crate::flow::{step_detail, A_APPLY};
use crate::graphs::{after, grant_all, graph, node, script, DIR};
use crate::lab::Lab;
use crate::phase5::Pair;

/// Where copies land on the Fedora host.
const IN: &str = "/tmp/sv-prod-probe/in";

/// Creates a folder of three small files in two levels and prints its path.
const TREE_APPLY: &str = "mkdir -p /tmp/sv-prod-probe/tree/sub \
&& echo one > /tmp/sv-prod-probe/tree/one.txt \
&& echo two > /tmp/sv-prod-probe/tree/sub/two.txt \
&& echo three > /tmp/sv-prod-probe/tree/sub/three.txt \
&& echo \"SV_OUT path /tmp/sv-prod-probe/tree\"\n";

/// `source` (a script node on Ubuntu, `h0`) and a Copy files node `copy` on
/// Fedora (`h1`) after it, taking the path from `source.path`.
fn graph_copy(lab: &Lab, pair: Pair, source: &str, apply: &str) -> Workflow {
    let mut copy = node("copy", COPY_FILES);
    copy.params.insert("from_host".into(), json!("h0"));
    copy.params.insert("dest_path".into(), json!(IN));
    copy.inputs
        .insert("from_path".into(), format!("{source}.path"));
    let mut wf = graph(
        &pair.ids(lab),
        vec![(0, script(source, apply)), (1, copy)],
        vec![after(source, "copy", When::Success)],
    );
    grant_all(&mut wf);
    wf
}

fn sha(lab: &Lab, host: usize, path: &str) -> Result<String> {
    let out = lab.exec(host, &format!("sha256sum < {path} 2>&1"))?;
    Ok(out
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string())
}

/// Sorted `sha256sum` listing of a folder with relative paths.
fn listing(lab: &Lab, host: usize, folder: &str) -> Result<String> {
    lab.exec(
        host,
        &format!(
            "cd {folder} && find . -type f -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum 2>&1"
        ),
    )
}

pub(crate) fn copy_files(lab: &mut Lab, pair: Pair) -> Result<()> {
    lab.exec(pair.ubuntu, &format!("rm -rf {DIR}"))?;
    lab.exec(pair.fedora, &format!("rm -rf {DIR}; mkdir -p {IN}"))?;
    let wf = graph_copy(lab, pair, "A", A_APPLY);
    let id = lab.save("probe phase5 copy file", &wf)?;

    // A first, so its outputs exist for the dry run, which reuses them.
    let first = lab.run(&id, RunMode::Only("A".into()), None)?;
    lab.checks.check(
        first.status_of("A") == Some(StepStatus::Succeeded),
        "A created the source file on Ubuntu",
    );
    let dry = lab.run(&id, RunMode::DryRun, None)?;
    lab.checks.check(
        dry.verdict_of("copy") == Some(DryVerdict::WillChange),
        "dry run: the copy is will_change",
    );
    let full = lab.run(&id, RunMode::Full, None)?;
    lab.checks.check(
        full.status == RunStatus::Succeeded
            && full.status_of("copy") == Some(StepStatus::Succeeded),
        "real run: the copy succeeded",
    );
    let source = sha(lab, pair.ubuntu, &format!("{DIR}/a.txt"))?;
    let copied = sha(lab, pair.fedora, &format!("{IN}/a.txt"))?;
    lab.checks.check(
        source.len() == 64 && source == copied,
        format!("sha256 of the source on Ubuntu equals the copy on Fedora ({source})"),
    );
    let dry = lab.run(&id, RunMode::DryRun, None)?;
    lab.checks.check(
        dry.verdict_of("copy") == Some(DryVerdict::UpToDate),
        "second dry run: up_to_date",
    );
    let again = lab.run(&id, RunMode::Only("copy".into()), None)?;
    let kind = again.last("copy").and_then(|s| s.kind);
    println!("    {}", step_detail(lab, &again, "copy")?);
    lab.checks.check(
        again.status_of("copy") == Some(StepStatus::Failed)
            && kind == Some(FailureKind::Precondition),
        "second real run without overwrite fails as precondition",
    );
    let after_again = sha(lab, pair.fedora, &format!("{IN}/a.txt"))?;
    lab.checks.check(
        after_again == copied,
        "the copy's sha256 is unchanged after the refused run",
    );

    folder(lab, pair)
}

/// A folder of three files in two levels, copied and compared by listing.
fn folder(lab: &mut Lab, pair: Pair) -> Result<()> {
    lab.exec(pair.fedora, &format!("rm -rf {IN}/tree"))?;
    let wf = graph_copy(lab, pair, "A2", TREE_APPLY);
    let id = lab.save("probe phase5 copy folder", &wf)?;
    let out = lab.run(&id, RunMode::Full, None)?;
    lab.checks.check(
        out.status == RunStatus::Succeeded && out.status_of("copy") == Some(StepStatus::Succeeded),
        "the folder copy succeeded",
    );
    let here = listing(lab, pair.ubuntu, &format!("{DIR}/tree"))?;
    let there = listing(lab, pair.fedora, &format!("{IN}/tree"))?;
    println!("{}", here.trim_end());
    lab.checks.check(
        here.lines().count() == 3 && here == there,
        "all three files have the same sha256 and relative path on both hosts",
    );
    Ok(())
}
