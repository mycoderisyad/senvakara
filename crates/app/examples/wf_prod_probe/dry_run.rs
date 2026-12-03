//! Check 8: a dry run changes nothing on the host.

use anyhow::Result;
use senvakara_app::{DryVerdict, RunMode, RunStatus};

use crate::graphs::{graph, script, DIR};
use crate::lab::{Lab, Outcome};

/// The runs of check 8, for the history check that reads them back.
pub(crate) struct DryRuns {
    pub workflow_id: String,
    pub first_dry: Outcome,
    pub full: Outcome,
    pub second_dry: Outcome,
}

/// Everything on the host a dry run could touch: checksums of the probe
/// folder's files and of two system files, and the folder's mtimes.
fn snapshot(lab: &Lab) -> Result<String> {
    lab.exec(
        0,
        &format!(
            "echo '-- files'; find {DIR} -type f 2>/dev/null | sort | xargs -r sha256sum; \
             echo '-- system'; sha256sum /etc/hostname /etc/os-release 2>&1; \
             echo '-- mtimes'; find {DIR} -printf '%p %T@ %y\\n' 2>/dev/null | sort"
        ),
    )
}

pub(crate) fn dry_run_changes_nothing(lab: &mut Lab) -> Result<DryRuns> {
    // P would change (its file is missing), Q is already as wanted.
    let mut p = script(
        "p",
        // The long line gives the history check something to page through.
        &format!(
            "mkdir -p {DIR} && echo p > {DIR}/p && echo \"applied p: $(seq 1 30 | tr '\\n' ' ')\"\n"
        ),
    );
    p.scripts.insert(
        "check.sh".into(),
        format!("[ -f {DIR}/p ] && exit 0 || exit 10\n"),
    );
    let mut q = script("q", &format!("mkdir -p {DIR} && echo q > {DIR}/q\n"));
    q.scripts.insert("check.sh".into(), "exit 0\n".into());
    let wf = graph(&lab.host_ids()[..1], vec![(0, p), (0, q)], Vec::new());
    let id = lab.save("probe dry run", &wf)?;

    // Start from a folder with one file in it, so the snapshot has content.
    lab.exec(
        0,
        &format!("rm -rf {DIR}; mkdir -p {DIR} && echo sentinel > {DIR}/sentinel"),
    )?;
    let before = snapshot(lab)?;
    let first_dry = lab.run(&id, RunMode::DryRun, None)?;
    let after = snapshot(lab)?;

    let checks = &mut lab.checks;
    checks.check(
        first_dry.status == RunStatus::Succeeded,
        "the dry run succeeded",
    );
    checks.check(
        first_dry.verdict_of("p") == Some(DryVerdict::WillChange),
        "P: will_change",
    );
    checks.check(
        first_dry.verdict_of("q") == Some(DryVerdict::UpToDate),
        "Q: up_to_date",
    );
    checks.check(
        first_dry.message.contains("1 would change") && first_dry.message.contains("1 up to date"),
        format!("the closing message counts them ({})", first_dry.message),
    );
    if before != after {
        println!("    before:\n{before}\n    after:\n{after}");
    }
    checks.check(
        before == after,
        "files, checksums and mtimes on the host are byte-identical after the dry run",
    );
    let p_file = lab.exec(0, &format!("[ -e {DIR}/p ] && echo there || echo absent"))?;
    lab.checks
        .check(p_file.trim() == "absent", "the dry run did not create p");

    let full = lab.run(&id, RunMode::Full, None)?;
    let p_file = lab.exec(0, &format!("cat {DIR}/p 2>&1"))?;
    let q_file = lab.exec(0, &format!("[ -e {DIR}/q ] && echo there || echo absent"))?;
    lab.checks.check(
        full.status == RunStatus::Succeeded && p_file.trim() == "p",
        "a normal run creates p",
    );
    lab.checks.check(
        q_file.trim() == "absent",
        "a normal run leaves Q alone (its check said up to date)",
    );

    let second_dry = lab.run(&id, RunMode::DryRun, None)?;
    lab.checks.check(
        second_dry.verdict_of("p") == Some(DryVerdict::UpToDate),
        "a second dry run: P is up_to_date",
    );
    Ok(DryRuns {
        workflow_id: id,
        first_dry,
        full,
        second_dry,
    })
}
