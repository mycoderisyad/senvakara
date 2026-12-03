//! The Copy files node (WF-PROD-35): one file or one folder from a path on
//! the source host into a folder of the node's host, as the signed-in user
//! on both, streamed through this PC by `sftp::copy_between` and
//! `copy_dir_between` (a 256 KiB buffer, no temporary copy on this PC; each
//! file is written as `<name>.part` and renamed when complete). Then one
//! checksum exec on each host compares every file; a difference removes
//! what the node wrote and fails the step. A dry run only compares.

mod verify;

use super::event::DryVerdict;
use super::outputs::resolve_inputs;
use super::remote::{dry_verdict, time_limit};
use super::runner::{connect_kind, Failure, StepCtx, StepResult};
use super::Outcome;
use crate::state::to_core;
use crate::workflows::catalog;
use senvakara_adapters_ssh::sftp::{copy_between, copy_dir_between, walk_remote};
use senvakara_adapters_ssh::{SftpSession, SshConnection};
use senvakara_core::ErrorCode;
use senvakara_workflow::{
    copy_path_problem, host_of_node, Binding, CheckedNode, FailureKind, ParamValue,
    COPY_HARD_MAX_BYTES, COPY_MAX_FILES, SOURCE_INPUT,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Longest wait to open a session or remove a partial copy.
const SFTP_TIMEOUT: Duration = Duration::from_secs(30);

/// One end of the copy.
pub(super) struct Side {
    pub name: String,
    pub conn: Arc<SshConnection>,
    pub sftp: SftpSession,
}

/// A copy with every value checked.
pub(super) struct Job {
    pub from: Side,
    pub to: Side,
    pub same_host: bool,
    /// The file or folder on the source host.
    pub source: String,
    pub dest_dir: String,
    /// `dest_dir` joined with the source's name: what the node writes.
    pub target: String,
    pub overwrite: bool,
    pub max_bytes: u64,
    pub timeout: Duration,
}

/// What the source holds.
pub(super) struct Source {
    pub is_dir: bool,
    /// Relative paths (`-` for a single file) with their sizes.
    pub files: Vec<(String, u64)>,
}

impl Source {
    pub fn total(&self) -> u64 {
        self.files.iter().map(|(_, size)| size).sum()
    }
}

fn precondition(message: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Precondition, message)
}

/// `dir` and `name` joined with one `/`.
fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

/// A size as people read it.
pub(super) fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GiB", b as f64 / f64::from(1u32 << 30)),
        b if b >= 1 << 20 => format!("{:.1} MiB", b as f64 / f64::from(1u32 << 20)),
        b if b >= 1 << 10 => format!("{:.1} KiB", b as f64 / 1024.0),
        b => format!("{b} bytes"),
    }
}

/// Runs the node: a copy, or in a dry run the comparison only.
pub(super) async fn run_node(ctx: &StepCtx<'_>, node: &CheckedNode) -> StepResult {
    let inputs = match resolve_inputs(ctx, node) {
        Ok(values) => values,
        Err(missing) if ctx.dry_run => {
            return Ok(dry_verdict(DryVerdict::Unknown, missing.message))
        }
        Err(missing) => return Err(missing),
    };
    let job = prepare(ctx, node, inputs.get(SOURCE_INPUT)).await?;
    if ctx.dry_run {
        return verify::dry_run(ctx, &job).await;
    }
    copy(ctx, &job).await
}

/// Checks the settings and opens both hosts. Nothing is written.
async fn prepare(
    ctx: &StepCtx<'_>,
    node: &CheckedNode,
    from_input: Option<&String>,
) -> Result<Job, Failure> {
    let Binding::Host { host_id } = &node.target else {
        return Err(precondition("Copy files runs on an SSH host"));
    };
    let text = |name: &str| match node.params.get(name) {
        Some(ParamValue::Text(t)) => Some(t.clone()),
        _ => None,
    };
    let from_host = text("from_host")
        .and_then(|anchor| host_of_node(&ctx.graph, &anchor).map(str::to_string))
        .ok_or_else(|| precondition("the source host is not an SSH host node of this workflow"))?;
    let source = from_input
        .cloned()
        .or_else(|| text("from_path"))
        .ok_or_else(|| precondition("set the source path"))?;
    let dest_dir = text("dest_path").ok_or_else(|| precondition("set the destination folder"))?;
    for (label, path) in [
        ("The source path", &source),
        ("The destination folder", &dest_dir),
    ] {
        if let Some(problem) = copy_path_problem(label, path) {
            return Err(precondition(problem));
        }
    }
    let source = source.trim_end_matches('/').to_string();
    let name = source
        .rsplit('/')
        .next()
        .filter(|n| !n.is_empty() && *n != ".")
        .ok_or_else(|| precondition("the source path names no file or folder"))?;
    let max_bytes = match node.params.get("max_bytes") {
        Some(ParamValue::Int(n)) => u64::try_from(*n).unwrap_or(1).clamp(1, COPY_HARD_MAX_BYTES),
        _ => 1 << 30,
    };
    let module_secs = catalog()
        .get(&node.module)
        .map_or(3600, |m| m.manifest.timeout_secs);
    let target = join(&dest_dir, name);
    let from = open(ctx, &from_host).await?;
    let to = open(ctx, host_id).await?;
    Ok(Job {
        from,
        to,
        same_host: from_host == *host_id,
        source,
        dest_dir,
        target,
        overwrite: matches!(node.params.get("overwrite"), Some(ParamValue::Bool(true))),
        max_bytes,
        timeout: time_limit(node, module_secs),
    })
}

/// A host's connection and an SFTP session on it; failing to get them is a
/// refusal, tried again by the engine.
async fn open(ctx: &StepCtx<'_>, host_id: &str) -> Result<Side, Failure> {
    let conn = ctx
        .app
        .state
        .connection(host_id)
        .await
        .map_err(|e| Failure::new(connect_kind(e.code), e.message))?;
    let name = ctx
        .app
        .state
        .db
        .lock()
        .unwrap()
        .get_host(host_id)
        .map_or_else(|_| host_id.to_string(), |h| h.display_name);
    let sftp = tokio::time::timeout(SFTP_TIMEOUT, conn.sftp())
        .await
        .map_err(|_| Failure::new(FailureKind::Refused, format!("{name} did not open SFTP")))?
        .map_err(|e| Failure::new(FailureKind::Refused, to_core("open SFTP", e).message))?;
    Ok(Side { name, conn, sftp })
}

/// What the source holds, without following links. Fails with a sentence.
pub(super) async fn inspect(job: &Job, stop: &AtomicBool) -> Result<Source, String> {
    let sftp = &job.from.sftp;
    let meta = sftp
        .symlink_metadata(job.source.clone())
        .await
        .map_err(|_| format!("{} cannot be read on {}", job.source, job.from.name))?;
    let source = if meta.file_type().is_dir() {
        let plan = walk_remote(sftp, &job.source, false, stop)
            .await
            .map_err(|e| to_core("list the source folder", e).message)?;
        Source {
            is_dir: true,
            files: plan.files,
        }
    } else {
        let size = sftp
            .metadata(job.source.clone())
            .await
            .map_err(|_| format!("{} cannot be read on {}", job.source, job.from.name))?
            .size
            .unwrap_or(0);
        Source {
            is_dir: false,
            files: vec![("-".into(), size)],
        }
    };
    if source.files.len() > COPY_MAX_FILES {
        return Err(format!(
            "{} holds more than {COPY_MAX_FILES} files",
            job.source
        ));
    }
    Ok(source)
}

/// How a transfer ended when it did not finish.
enum Stopped {
    Cancelled,
    TimedOut,
    Failed(senvakara_core::CoreError),
}

async fn copy(ctx: &StepCtx<'_>, job: &Job) -> StepResult {
    let title = ctx.title(ctx.node_id());
    let stop = AtomicBool::new(false);
    let source = inspect(job, &stop).await.map_err(precondition)?;
    let total = source.total();
    if total > job.max_bytes {
        return Err(precondition(format!(
            "{} holds {}, more than the {} this node allows",
            job.source,
            size(total),
            size(job.max_bytes)
        )));
    }
    let dest_is_dir = job
        .to
        .sftp
        .metadata(job.dest_dir.clone())
        .await
        .is_ok_and(|m| m.is_dir());
    if !dest_is_dir {
        return Err(precondition(format!(
            "the folder {} does not exist on {}",
            job.dest_dir, job.to.name
        )));
    }
    let existed = job
        .to
        .sftp
        .try_exists(job.target.clone())
        .await
        .unwrap_or(true);
    if existed && !job.overwrite {
        return Err(precondition(format!(
            "{} already exists on {}; turn on \"Replace an existing copy\" to replace it",
            job.target, job.to.name
        )));
    }
    ctx.log(format!(
        "[{title}] copying {} ({}) from {} to {} on {}",
        job.source,
        size(total),
        job.from.name,
        job.target,
        job.to.name
    ));
    if let Err(stopped) = transfer(ctx, job, &source, &stop).await {
        verify::clean_up(job, &source, existed, false).await;
        return Err(match stopped {
            Stopped::Cancelled => super::runner::cancelled_by_user(),
            Stopped::TimedOut => Failure::new(
                FailureKind::Timeout,
                format!(
                    "the copy took longer than {} s and was stopped",
                    job.timeout.as_secs()
                ),
            ),
            Stopped::Failed(e) if e.code == ErrorCode::Conflict => precondition(e.message),
            Stopped::Failed(e) => Failure::new(
                FailureKind::Exit,
                format!("the copy failed and was removed: {}", e.message),
            ),
        });
    }
    let files = match verify::verify(ctx, job).await {
        Ok(files) => files,
        Err(failure) => {
            verify::clean_up(job, &source, existed, true).await;
            return Err(failure);
        }
    };
    ctx.capture_line(&format!("SV_OUT path {}", job.target));
    Ok(Outcome {
        detail: format!(
            "copied {files} file(s), {}, to {} on {}; SHA-256 matches on both hosts",
            size(total),
            job.target,
            job.to.name
        ),
        changed: Some(true),
        exit_code: Some(0),
        verdict: None,
    })
}

/// Streams the source to the target. A cancel, the time limit or more bytes
/// than allowed stop it; what it wrote is left for [`verify::clean_up`].
async fn transfer(
    ctx: &StepCtx<'_>,
    job: &Job,
    source: &Source,
    stop: &AtomicBool,
) -> Result<(), Stopped> {
    let over = AtomicBool::new(false);
    let is_cancelled = || ctx.cancelled() || *ctx.cancel_rx.borrow();
    let progress = |done: u64, _total: u64| {
        if done > job.max_bytes {
            over.store(true, Ordering::Relaxed);
            stop.store(true, Ordering::Relaxed);
        }
        if is_cancelled() {
            stop.store(true, Ordering::Relaxed);
        }
    };
    let streamed = async {
        if source.is_dir {
            copy_dir_between(
                &job.from.sftp,
                &job.source,
                &job.to.sftp,
                &job.dest_dir,
                job.overwrite,
                job.same_host,
                stop,
                progress,
            )
            .await
            .map(|_| ())
        } else {
            copy_between(
                &job.from.sftp,
                &job.source,
                &job.to.sftp,
                &job.dest_dir,
                job.overwrite,
                job.same_host,
                stop,
                progress,
            )
            .await
            .map(|_| ())
        }
    };
    let mut cancel = ctx.cancel_rx.clone();
    let cancelled = async move {
        while !*cancel.borrow_and_update() {
            if cancel.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    let ended = tokio::select! {
        ended = tokio::time::timeout(job.timeout, streamed) => ended,
        () = cancelled => return Err(Stopped::Cancelled),
    };
    match ended {
        Ok(Ok(())) => Ok(()),
        Err(_) => Err(Stopped::TimedOut),
        Ok(Err(e)) => {
            let e = to_core("copy files", e);
            if over.load(Ordering::Relaxed) {
                Err(Stopped::Failed(senvakara_core::CoreError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "the source grew past {} while it was copied",
                        size(job.max_bytes)
                    ),
                )))
            } else if e.code == ErrorCode::Cancelled || is_cancelled() {
                Err(Stopped::Cancelled)
            } else {
                Err(Stopped::Failed(e))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_paths_read_plainly() {
        assert_eq!(size(512), "512 bytes");
        assert_eq!(size(1536), "1.5 KiB");
        assert_eq!(size(3 << 20), "3.0 MiB");
        assert_eq!(size(1 << 30), "1.0 GiB");
        assert_eq!(join("/srv/in/", "a.tar"), "/srv/in/a.tar");
        assert_eq!(join("/", "a.tar"), "/a.tar");
    }
}
