//! One host's combined security read: the exec, the split, the parsers
//! and the difference to the previous read.

use std::sync::Arc;
use std::time::Duration;

use senvakara_adapters_ssh::{ExecEvent, ExecLimits};
use senvakara_monitor_core::logline::{FileClock, LineReader, LineSplitter, Origin, Timestamp};
use senvakara_monitor_core::logquery::{render_remote, TimeRange};
use senvakara_monitor_core::security::{
    security_journal_command, split_combined_output, AccountSnapshot, CombinedOutput, FileTail,
    KeySnapshot, ListenerSnapshot, PendingUpdates, SecurityPart, SecurityReadPlan, SecuritySummary,
    UpdateTool, AUTH_LOG_DEBIAN, FAIL2BAN_LOG,
};
use tokio::sync::watch;

use super::views::{part_sentence, HostSecurityView, PartView, SummaryView};
use super::Previous;
use crate::monitoring::collect;
use crate::monitoring::logs::{now, NotReadable};
use crate::monitoring::scheduler::Access;
use crate::posture::PostureView;
use crate::App;

/// Hosts read in one call.
pub(super) const MAX_HOSTS: usize = 16;
/// The span of SSH and sudo events read.
pub const EVENTS_SPAN_SECS: i64 = 24 * 3600;
/// Journal entries read.
pub const JOURNAL_CAP: usize = 5_000;
/// Bytes read of the end of auth.log and of fail2ban.log.
pub const LOG_TAIL_BYTES: u64 = 2 * 1024 * 1024;
/// Output kept of one read; more ends the part being read as incomplete.
pub const MAX_OUTPUT: usize = 12 * 1024 * 1024;
/// Time budget of one read; `apt-get --simulate` takes the longest.
pub const SECURITY_TIMEOUT: Duration = Duration::from_secs(90);

/// Prints the host's UTC offset and clock, then runs the combined read.
const CLOCK: &str = "printf '@@SV-CLOCK %s %s\\n' \"$(date +%z)\" \"$(date +%s)\"\n";

fn skipped(host_id: &str, why: NotReadable) -> HostSecurityView {
    HostSecurityView {
        host_id: host_id.to_string(),
        reason: Some(why.sentence()),
        not_readable: Some(why),
        read_at: None,
        parts: Vec::new(),
        summary: None,
        listeners: Vec::new(),
        public_listeners: 0,
        uid0_accounts: Vec::new(),
        accounts: 0,
        keys: 0,
        updates: None,
        changes: Vec::new(),
        first_read: false,
        auth_log_counted: false,
        posture: None,
        posture_checked_at: None,
    }
}

/// The plan of one read with `nonce`, over the last day.
fn plan(nonce: String, now: Timestamp) -> Result<String, String> {
    let range =
        TimeRange::new(now.saturating_add_secs(-EVENTS_SPAN_SECS), now).ok_or("no event range")?;
    let journal = security_journal_command(range, JOURNAL_CAP, None).map_err(|e| e.to_string())?;
    let plan = SecurityReadPlan {
        nonce,
        journal: Some(journal),
        auth_log: Some(FileTail {
            path: AUTH_LOG_DEBIAN.to_string(),
            bytes: LOG_TAIL_BYTES,
        }),
        fail2ban_log: Some(FileTail {
            path: FAIL2BAN_LOG.to_string(),
            bytes: LOG_TAIL_BYTES,
        }),
        updates: true,
    };
    let command = plan.command().map_err(|e| e.to_string())?;
    let rendered = render_remote(&command).map_err(|e| e.to_string())?;
    Ok(format!("{CLOCK}exec {rendered}\n"))
}

/// Reads `host_id`'s Security tab and compares it with the previous read.
pub(super) async fn read_host(
    app: &Arc<App>,
    host_id: &str,
    posture: Option<&PostureView>,
    cancel: watch::Receiver<bool>,
) -> HostSecurityView {
    if let Access::NeedsUser(message) = collect::access(app, host_id) {
        return skipped(host_id, NotReadable::NeedsUser { message });
    }
    let state = &app.monitor.service.security;
    let nonce = state.nonce();
    let script = match plan(nonce.clone(), now()) {
        Ok(script) => script,
        Err(message) => return skipped(host_id, NotReadable::Refused { message }),
    };
    let conn = match app.state.connection(host_id).await {
        Ok(conn) => conn,
        Err(e) => return skipped(host_id, NotReadable::Failed { message: e.message }),
    };
    let mut out = Vec::new();
    let report = conn
        .exec_stream(
            &["sh", "-c", &script, "sv-security"],
            None,
            ExecLimits {
                timeout: SECURITY_TIMEOUT,
                drain: Duration::from_secs(2),
            },
            cancel,
            |event| {
                if let ExecEvent::Stdout(bytes) = event {
                    let room = MAX_OUTPUT.saturating_sub(out.len());
                    out.extend_from_slice(&bytes[..bytes.len().min(room)]);
                }
            },
            // Every part ends by itself; a cancelled read ends at its next
            // write to the closed channel.
            || async {},
        )
        .await;
    if let Err(e) = report {
        let message = crate::state::to_core("read the security parts", e).message;
        return skipped(host_id, NotReadable::Failed { message });
    }
    let (clock, body) = clock_line(&out);
    let combined = split_combined_output(body, &nonce);
    let user = app
        .state
        .db
        .lock()
        .unwrap()
        .get_host(host_id)
        .ok()
        .and_then(|h| h.ssh.map(|s| s.username))
        .unwrap_or_default();
    let mut view = parse(host_id, &combined, clock, &user, app);
    if let Some(p) = posture {
        view.posture = Some(p.posture.clone());
        view.posture_checked_at = Some(p.checked_at.clone());
    }
    crate::logging::info(&format!(
        "monitoring security: read {} bytes, {} changes, {} parts unavailable",
        out.len(),
        view.changes.len(),
        view.parts.iter().filter(|p| !p.available).count()
    ));
    view
}

/// The host's clock from the first line, and the rest.
fn clock_line(out: &[u8]) -> (FileClock, &[u8]) {
    let fallback = FileClock {
        read_time: now(),
        utc_offset_secs: 0,
    };
    let Some(end) = out.iter().position(|&b| b == b'\n') else {
        return (fallback, out);
    };
    let line = String::from_utf8_lossy(&out[..end]);
    let mut head = crate::monitoring::logs::remote::Head::default();
    head.push(format!("{line}\n@@SV-PID 0\n").as_bytes());
    let clock = FileClock {
        read_time: head
            .host_now
            .and_then(Timestamp::from_unix_secs)
            .unwrap_or(fallback.read_time),
        utc_offset_secs: head.utc_offset_secs.unwrap_or(0),
    };
    match line.starts_with("@@SV-CLOCK ") {
        true => (clock, &out[end + 1..]),
        false => (fallback, out),
    }
}

/// Feeds a part's lines to `summary` through `reader`.
fn observe(summary: &mut SecuritySummary, mut reader: LineReader, bytes: &[u8]) {
    let mut splitter = LineSplitter::new();
    let mut raws = splitter.push(bytes);
    raws.extend(splitter.finish());
    for raw in raws {
        if let Ok(line) = reader.read(&raw) {
            summary.observe_line(&line);
        }
    }
}

fn parse(
    host_id: &str,
    combined: &CombinedOutput,
    clock: FileClock,
    user: &str,
    app: &App,
) -> HostSecurityView {
    let mut view = skipped(host_id, NotReadable::NotFound);
    view.not_readable = None;
    view.reason = None;
    view.read_at = Some(clock.read_time.unix_secs_floor());
    view.parts = combined
        .parts
        .iter()
        .map(|p| PartView {
            part: p.part,
            available: p.outcome.is_ok(),
            reason: p
                .outcome
                .as_ref()
                .err()
                .map(|why| part_sentence(p.part, why)),
            unavailable: p.outcome.clone().err(),
        })
        .collect();
    let text = |part| combined.get(part).and_then(|p| p.text());
    let bytes = |part| combined.get(part).and_then(|p| p.outcome.as_ref().ok());
    let ports = text(SecurityPart::Ports).map(|t| ListenerSnapshot::parse(&t));
    let accounts = text(SecurityPart::Passwd)
        .zip(text(SecurityPart::Group))
        .map(|(passwd, group)| AccountSnapshot::parse(&passwd, &group));
    let keys = text(SecurityPart::Keys).map(|t| KeySnapshot::parse(&t));
    let tool = combined
        .get(SecurityPart::Updates)
        .and_then(|p| p.tool)
        .unwrap_or(UpdateTool::Apt);
    view.updates = text(SecurityPart::Updates).map(|t| PendingUpdates::parse(tool, &t));

    let origin = Origin {
        host: host_id.to_string(),
        app: String::new(),
        component: String::new(),
    };
    let mut summary = SecuritySummary::new();
    if let Some(journal) = bytes(SecurityPart::Journal) {
        observe(&mut summary, LineReader::journal(origin.clone()), journal);
    } else if let Some(auth) = bytes(SecurityPart::AuthLog) {
        let reader = LineReader::file(origin.clone(), AUTH_LOG_DEBIAN, clock, 0, true);
        observe(&mut summary, reader, auth);
        view.auth_log_counted = true;
    }
    if let Some(fail2ban) = bytes(SecurityPart::Fail2banLog) {
        let reader = LineReader::file(origin, FAIL2BAN_LOG, clock, 0, true);
        observe(&mut summary, reader, fail2ban);
    }
    view.summary = Some(SummaryView::of(&summary, clock.read_time));

    if let Some(ports) = &ports {
        view.listeners = ports.listeners.clone();
        view.public_listeners = ports.public().count();
    }
    if let Some(accounts) = &accounts {
        view.uid0_accounts = accounts
            .uid0_accounts()
            .iter()
            .map(|s| s.to_string())
            .collect();
        view.accounts = accounts.accounts.len();
    }
    view.keys = keys.as_ref().map_or(0, |k| k.keys.len());

    let mut all = app.monitor.service.security.previous.lock().unwrap();
    let previous = all.entry(host_id.to_string()).or_default();
    view.first_read = previous.ports.is_none() && previous.accounts.is_none();
    let time = clock.read_time;
    view.changes = changes(
        previous,
        ports.as_ref(),
        accounts.as_ref(),
        keys.as_ref(),
        user,
        time,
    );
    if let Some(ports) = ports {
        previous.ports = Some(ports);
    }
    if let Some(accounts) = accounts {
        previous.accounts = Some(accounts);
    }
    if let Some(keys) = keys {
        previous.keys = Some(keys);
    }
    view
}

/// Listener, account and key events from the previous snapshots. A part
/// that did not come back this time makes no event.
fn changes(
    previous: &Previous,
    ports: Option<&ListenerSnapshot>,
    accounts: Option<&AccountSnapshot>,
    keys: Option<&KeySnapshot>,
    user: &str,
    time: Timestamp,
) -> Vec<senvakara_monitor_core::security::SecurityEvent> {
    let mut events = Vec::new();
    if let (Some(old), Some(new)) = (&previous.ports, ports) {
        events.extend(old.diff(new, time));
    }
    if let (Some(old), Some(new)) = (&previous.accounts, accounts) {
        events.extend(old.diff(new, time));
    }
    match (&previous.keys, keys) {
        (Some(old), Some(new)) => events.extend(old.diff(new, user, time)),
        // Keys that appear where there were none: every one is new.
        (None, Some(new)) if previous.ports.is_some() => {
            events.extend(KeySnapshot::default().diff(new, user, time));
        }
        _ => {}
    }
    events
}
