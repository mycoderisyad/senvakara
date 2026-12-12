//! One access log read: the newest window through the fixed preamble of
//! the log reader, and the previous rotation when the range needs it.

use std::sync::Arc;
use std::time::Duration;

use senvakara_adapters_ssh::SshConnection;
use senvakara_monitor_core::access::{AccessAggregate, AccessFormat, AccessReader};
use senvakara_monitor_core::logline::Timestamp;
use senvakara_monitor_core::logquery::{TimeRange, MAX_SOURCE_BYTES};
use serde::Serialize;
use tokio::sync::watch;

use super::AccessLogView;
use crate::monitoring::collect;
use crate::monitoring::logs::remote::{self, Flow, Program, ReadSpec, READ_SCRIPT};
use crate::monitoring::logs::NotReadable;
use crate::monitoring::scheduler::Access;
use crate::App;

/// The newest bytes of a log read for a report.
pub const ACCESS_WINDOW_BYTES: u64 = MAX_SOURCE_BYTES;
/// The newest bytes read for the signals of the last 5 minutes.
pub const SIGNALS_WINDOW_BYTES: u64 = 1024 * 1024;
/// Time budget of one log read.
pub const ACCESS_TIMEOUT: Duration = Duration::from_secs(30);

/// Whether the previous rotation was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    /// The window reached back before the range: not needed.
    NotNeeded,
    Read,
    /// `access.log.1` is gzip: not read agentless.
    Gzip,
    NotFound,
    NotReadable,
}

/// What one window read gave.
struct Window {
    agg: AccessAggregate,
    earliest: Option<Timestamp>,
    bytes: u64,
    start: u64,
    gzip: bool,
}

/// Reads the newest `window` bytes of `path` into a new aggregate.
async fn read_window(
    conn: &Arc<SshConnection>,
    path: &str,
    range: TimeRange,
    bucket: u32,
    window: u64,
    cancel: watch::Receiver<bool>,
) -> Result<Window, NotReadable> {
    let mut agg = AccessAggregate::new(range, bucket).map_err(|e| NotReadable::Failed {
        message: e.to_string(),
    })?;
    let mut reader: Option<AccessReader> = None;
    let (mut bytes, mut gzip) = (0u64, false);
    let spec = ReadSpec {
        script: READ_SCRIPT.to_string(),
        args: vec!["window".into(), path.to_string(), window.to_string()],
        comm: "dd",
        timeout: ACCESS_TIMEOUT,
    };
    let end = remote::read(conn, spec, cancel, |head, is_err, data| {
        if is_err {
            return Flow::More;
        }
        if head.magic.as_deref() == Some("1f8b") {
            gzip = true;
            return Flow::Stop;
        }
        bytes += data.len() as u64;
        let reader = reader.get_or_insert_with(|| {
            let fresh = AccessReader::new(AccessFormat::Unknown);
            match head.size {
                Some((_, start)) if start > 0 => fresh.starting_mid_line(),
                _ => fresh,
            }
        });
        reader.push(data, &mut agg);
        Flow::More
    })
    .await
    .map_err(|e| NotReadable::Failed {
        message: crate::state::to_core("read the access log", e).message,
    })?;
    if let Some(reason) = end.head.not_readable(Program::File) {
        return Err(reason);
    }
    gzip |= end.head.magic.as_deref() == Some("1f8b");
    if end.exit.is_some_and(|c| c != 0) && bytes == 0 && !gzip {
        return Err(NotReadable::Failed {
            message: end.stderr.lines().next().unwrap_or("dd failed").to_string(),
        });
    }
    let earliest = reader.as_ref().and_then(AccessReader::earliest);
    if let Some(reader) = reader {
        reader.finish(&mut agg);
    }
    Ok(Window {
        agg,
        earliest,
        bytes,
        start: end.head.size.map_or(0, |(_, start)| start),
        gzip,
    })
}

/// The connection of a host that needs nobody, else why not.
async fn connect(app: &Arc<App>, host_id: &str) -> Result<Arc<SshConnection>, NotReadable> {
    if let Access::NeedsUser(message) = collect::access(app, host_id) {
        return Err(NotReadable::NeedsUser { message });
    }
    app.state
        .connection(host_id)
        .await
        .map_err(|e| NotReadable::Failed { message: e.message })
}

/// Reads one site log for a report; the aggregate when it could be read.
pub(super) async fn read_site(
    app: &Arc<App>,
    host_id: &str,
    path: &str,
    range: TimeRange,
    bucket: u32,
    cancel: watch::Receiver<bool>,
) -> (AccessLogView, Option<AccessAggregate>) {
    let mut view = AccessLogView {
        host_id: host_id.to_string(),
        path: path.to_string(),
        component_ids: Vec::new(),
        bytes_read: 0,
        window_start: 0,
        rotation: Rotation::NotNeeded,
        report: None,
        not_readable: None,
        reason: None,
    };
    let fail = |mut view: AccessLogView, why: NotReadable| {
        view.reason = Some(why.sentence());
        view.not_readable = Some(why);
        (view, None)
    };
    let conn = match connect(app, host_id).await {
        Ok(conn) => conn,
        Err(why) => return fail(view, why),
    };
    let current = read_window(
        &conn,
        path,
        range,
        bucket,
        ACCESS_WINDOW_BYTES,
        cancel.clone(),
    );
    let mut current = match current.await {
        Ok(window) => window,
        Err(why) => return fail(view, why),
    };
    view.bytes_read = current.bytes;
    view.window_start = current.start;
    let older_needed =
        current.start == 0 && current.earliest.is_none_or(|first| first > range.start);
    if older_needed && !*cancel.borrow() {
        let rotated = format!("{path}.1");
        let old = read_window(&conn, &rotated, range, bucket, ACCESS_WINDOW_BYTES, cancel).await;
        view.rotation = match old {
            Ok(old) if old.gzip => Rotation::Gzip,
            Ok(old) => {
                view.bytes_read += old.bytes;
                let _ = current.agg.merge(&old.agg);
                Rotation::Read
            }
            Err(NotReadable::NotFound) => Rotation::NotFound,
            Err(_) => Rotation::NotReadable,
        };
    }
    crate::logging::info(&format!(
        "monitoring access: read {} bytes of a log, rotation {:?}",
        view.bytes_read, view.rotation
    ));
    (view, Some(current.agg))
}

/// Reads the newest 1 MiB of one site log for the signals.
pub(super) async fn read_signals(
    app: &Arc<App>,
    host_id: &str,
    path: &str,
    range: TimeRange,
    bucket: u32,
    cancel: watch::Receiver<bool>,
) -> Result<AccessAggregate, NotReadable> {
    let conn = connect(app, host_id).await?;
    let window = read_window(&conn, path, range, bucket, SIGNALS_WINDOW_BYTES, cancel).await?;
    Ok(window.agg)
}

/// Sentences about what was not read.
pub(super) fn notes(views: &[AccessLogView], logs: &super::SiteLogs) -> Vec<String> {
    let mut notes = Vec::new();
    if views.iter().any(|v| v.window_start > 0) {
        notes.push(format!(
            "Only the newest {} MiB of a log are read: older entries of the range are left out",
            ACCESS_WINDOW_BYTES / (1024 * 1024)
        ));
    }
    if views.iter().any(|v| v.rotation == Rotation::Gzip) {
        notes.push("The previous rotation is gzip and is not read agentless".into());
    }
    if views.iter().any(|v| v.rotation == Rotation::Read) {
        notes.push(
            "Rotations older than access.log.1 are gzip files and are not read agentless".into(),
        );
    }
    if logs.values().any(|ids| ids.len() > 1) {
        notes.push(
            "Sites that share one access log are counted together unless its format logs the host"
                .into(),
        );
    }
    notes
}
