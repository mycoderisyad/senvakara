//! Check 10: the runs of check 8 read back through the history API.

use anyhow::{bail, Result};

use crate::dry_run::DryRuns;
use crate::lab::Lab;

/// The whole log of a step, read in pieces of `max_bytes`: the text and the
/// number of pieces. Fails when a piece does not continue where the last
/// one ended, or is empty before the end.
pub(crate) fn read_log(
    lab: &Lab,
    run_id: &str,
    ordinal: usize,
    max_bytes: usize,
) -> Result<(String, usize)> {
    let (mut text, mut offset, mut pieces) = (String::new(), 0u64, 0usize);
    loop {
        let chunk = lab.backend.block_on(lab.app.workflow_run_log(
            run_id.into(),
            ordinal,
            offset,
            max_bytes,
        ))?;
        pieces += 1;
        if chunk.next_offset != offset + chunk.text.len() as u64 {
            bail!(
                "a piece at byte {offset} ended at {} but holds {} bytes",
                chunk.next_offset,
                chunk.text.len()
            );
        }
        if chunk.text.is_empty() && !chunk.eof {
            bail!("an empty piece at byte {offset} that is not the end");
        }
        text.push_str(&chunk.text);
        offset = chunk.next_offset;
        if chunk.eof {
            return Ok((text, pieces));
        }
        if pieces > 100_000 {
            bail!("the log did not end after {pieces} pieces");
        }
    }
}

pub(crate) fn run_history(lab: &mut Lab, runs: &DryRuns) -> Result<()> {
    let listed = lab.app.workflow_runs(&runs.workflow_id, 20)?;
    let ids: Vec<&str> = listed.iter().map(|r| r.id.as_str()).collect();
    let modes: Vec<&str> = listed.iter().map(|r| r.mode.as_str()).collect();
    println!("    listed newest first: {modes:?}");
    let expected = [
        runs.second_dry.run_id.as_str(),
        runs.full.run_id.as_str(),
        runs.first_dry.run_id.as_str(),
    ];
    lab.checks.check(
        ids == expected,
        "the three runs of check 8 are listed newest first",
    );
    lab.checks.check(
        modes == ["dry_run", "full", "dry_run"],
        "their modes are dry_run, full, dry_run",
    );

    let detail = lab.app.workflow_run_detail(&runs.full.run_id)?;
    let Some(step) = detail
        .steps
        .iter()
        .find(|s| s.node_id.as_deref() == Some("p"))
    else {
        bail!("the normal run has no step for P");
    };
    println!(
        "    step P: {} ms, attempt {}, script {} ({}), log {:?} bytes",
        step.duration_ms.unwrap_or(-1),
        step.attempt,
        step.script_sha256.as_deref().unwrap_or("none"),
        step.script_source.as_deref().unwrap_or("none"),
        step.log_bytes
    );
    lab.checks.check(
        step.duration_ms.is_some_and(|ms| ms >= 0),
        "the step has a duration",
    );
    lab.checks
        .check(step.attempt == 1, "the step ran as attempt 1");
    let hash = step.script_sha256.as_deref().unwrap_or("");
    lab.checks.check(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "the step records the script's SHA-256 (64 hex characters)",
    );
    lab.checks.check(
        step.script_source.is_some(),
        "the step records where its script came from",
    );

    let (whole, _) = read_log(lab, &runs.full.run_id, step.ordinal, 256 * 1024)?;
    lab.checks.check(
        whole.contains("applied p"),
        "the log holds the step's output",
    );
    lab.checks.check(
        step.log_bytes == Some(whole.len() as u64),
        "the log is as long as the step says",
    );
    let (paged, pieces) = read_log(lab, &runs.full.run_id, step.ordinal, 16)?;
    lab.checks.check(
        pieces > 1 && paged == whole,
        format!(
            "reading 16 bytes at a time ({pieces} pieces) gives the same text, nothing lost or repeated"
        ),
    );
    Ok(())
}
