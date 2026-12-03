//! Checking a copy: the SHA-256 of every file on both hosts (one exec of
//! the fixed checksum script on each), removing what the node wrote when a
//! copy is stopped or does not match, and the dry run, which only compares.

use super::{inspect, size, Job, Side, Source, SFTP_TIMEOUT};
use crate::wfrun::event::DryVerdict;
use crate::wfrun::remote::dry_verdict;
use crate::wfrun::runner::{Failure, StepCtx, StepResult};
use senvakara_adapters_ssh::sftp::{remove, walk_remote};
use senvakara_adapters_ssh::{ExecEnd, ExecEvent, ExecLimits};
use senvakara_workflow::{compare_sums, parse_sums, FailureKind, SUM_SCRIPT};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Checksum output kept from one host: 50,000 lines of about 100 bytes.
const MAX_SUMS: usize = 8 * 1024 * 1024;

/// The checksums of `path` on `side`, by relative path (`-` for a file).
/// Fails with a sentence.
async fn sums(
    ctx: &StepCtx<'_>,
    side: &Side,
    path: &str,
    timeout: Duration,
) -> Result<BTreeMap<String, String>, Failure> {
    let mut out: Vec<u8> = Vec::new();
    let report = side
        .conn
        .exec_stream(
            &["bash", "-c", SUM_SCRIPT, "sv-sum", path],
            None,
            ExecLimits {
                timeout,
                drain: Duration::from_secs(2),
            },
            ctx.cancel_rx.clone(),
            |event| {
                if let ExecEvent::Stdout(bytes) = event {
                    if out.len() < MAX_SUMS {
                        out.extend_from_slice(&bytes);
                    }
                }
            },
            || async {},
        )
        .await
        .map_err(|e| {
            let e = crate::state::to_core("compute checksums", e);
            Failure::new(FailureKind::Exit, e.message)
        })?;
    let host = &side.name;
    match report.end {
        ExecEnd::Exited(0) => parse_sums(&String::from_utf8_lossy(&out))
            .map_err(|why| Failure::new(FailureKind::Exit, format!("{host}: {why}"))),
        ExecEnd::Exited(3) => Err(Failure::new(
            FailureKind::Exit,
            format!("{host} has neither sha256sum nor shasum"),
        )),
        ExecEnd::Exited(4) => Err(Failure::new(
            FailureKind::Exit,
            format!("{path} is not on {host}"),
        )),
        ExecEnd::Exited(code) => Err(Failure::exit(
            code,
            format!("the checksums on {host} failed with exit status {code}"),
        )),
        ExecEnd::Cancelled => Err(crate::wfrun::runner::cancelled_by_user()),
        ExecEnd::TimedOut => Err(Failure::new(
            FailureKind::Timeout,
            format!("the checksums on {host} took too long"),
        )),
        ExecEnd::Signalled(_) | ExecEnd::Lost => Err(Failure::new(
            FailureKind::Exit,
            format!("the checksums on {host} did not finish"),
        )),
    }
}

/// Compares the source with the copy; returns how many files match.
pub(super) async fn verify(ctx: &StepCtx<'_>, job: &Job) -> Result<usize, Failure> {
    let source = sums(ctx, &job.from, &job.source, job.timeout).await?;
    let copy = sums(ctx, &job.to, &job.target, job.timeout).await?;
    compare_sums(&source, &copy).map_err(|why| {
        Failure::new(
            FailureKind::Exit,
            format!("the copy does not match the source and was removed: {why}"),
        )
    })
}

/// Removes what the node wrote. A target that was not there before goes
/// whole. Over an earlier copy, a stopped transfer leaves only its partial
/// files to remove, a copy that does not match every file it wrote.
pub(super) async fn clean_up(job: &Job, source: &Source, existed: bool, written: bool) {
    let sftp = &job.to.sftp;
    let work = async {
        if !existed {
            let _ = sftp.remove_file(format!("{}.part", job.target)).await;
            let _ = remove(sftp, &job.target).await;
            return;
        }
        for (file, _) in &source.files {
            let path = if source.is_dir {
                format!("{}/{file}", job.target)
            } else {
                job.target.clone()
            };
            let _ = sftp.remove_file(format!("{path}.part")).await;
            if written {
                let _ = sftp.remove_file(path).await;
            }
        }
    };
    let _ = tokio::time::timeout(SFTP_TIMEOUT, work).await;
}

/// What a real run would do, without writing: will change when the target
/// is missing or differs in size, up to date when sizes and SHA-256 match,
/// unknown when the source cannot be read.
pub(super) async fn dry_run(ctx: &StepCtx<'_>, job: &Job) -> StepResult {
    let stop = AtomicBool::new(false);
    let source = match inspect(job, &stop).await {
        Ok(source) => source,
        Err(why) => return Ok(dry_verdict(DryVerdict::Unknown, why)),
    };
    let what = format!("{} ({})", job.source, size(source.total()));
    let change = |why: &str| {
        let note = if job.overwrite {
            ""
        } else {
            "; Replace an existing copy is off, so a real run would stop"
        };
        Ok(dry_verdict(DryVerdict::WillChange, format!("{why}{note}")))
    };
    let Ok(meta) = job.to.sftp.symlink_metadata(job.target.clone()).await else {
        return Ok(dry_verdict(
            DryVerdict::WillChange,
            format!("would copy {what} to {} on {}", job.target, job.to.name),
        ));
    };
    if meta.file_type().is_dir() != source.is_dir {
        return change(&format!("{} is of another kind", job.target));
    }
    let there: BTreeMap<String, u64> = if source.is_dir {
        match walk_remote(&job.to.sftp, &job.target, false, &stop).await {
            Ok(plan) => plan.files.into_iter().collect(),
            Err(_) => return change(&format!("{} cannot be listed", job.target)),
        }
    } else {
        BTreeMap::from([("-".to_string(), meta.size.unwrap_or(0))])
    };
    let differs = source
        .files
        .iter()
        .any(|(file, bytes)| there.get(file) != Some(bytes));
    if differs {
        return change(&format!("{} differs in size from the source", job.target));
    }
    let limit = job.timeout;
    let compared = match sums(ctx, &job.from, &job.source, limit).await {
        Ok(here) => match sums(ctx, &job.to, &job.target, limit).await {
            Ok(there) => compare_sums(&here, &there),
            Err(failure) => return Ok(dry_verdict(DryVerdict::Unknown, failure.message)),
        },
        Err(failure) => return Ok(dry_verdict(DryVerdict::Unknown, failure.message)),
    };
    match compared {
        Ok(files) => Ok(dry_verdict(
            DryVerdict::UpToDate,
            format!("{files} file(s) at {} match the source", job.target),
        )),
        Err(why) => change(&why),
    }
}
