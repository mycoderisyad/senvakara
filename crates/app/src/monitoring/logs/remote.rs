//! One read-only exec of a log reader: a fixed shell preamble prints
//! control lines (`@@SV-...`), the last one the reader's process id, then
//! `exec`s the reader. Stopping kills that process id in a second exec,
//! because closing an SSH channel does not end a program that is not
//! writing (a followed journal, a quiet `tail -F`).
//!
//! - Only lines up to the `@@SV-PID` line are control lines; everything
//!   after it is the reader's output, whatever it holds.
//! - The kill script checks that the id is a number above 1, that the
//!   process belongs to the SSH user and that its name is the reader's,
//!   so a reused id of another program is never signalled. It sends TERM,
//!   then KILL after about 2 s.
//! - A stop before the id arrived cannot kill: the remote reader then ends
//!   by its own bound (a cap, a dead pipe at its next write).
//! - Nothing is written on the host and nothing uses sudo.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use senvakara_adapters_ssh::{ExecEnd, ExecEvent, ExecLimits, SshConnection};
use tokio::sync::watch;
use tokio::time::Instant;

use super::views::NotReadable;

/// Bytes of control lines before the data; more means a broken preamble.
const MAX_HEAD_BYTES: usize = 8 * 1024;
/// Longest the kill exec may take; its script waits at most about 2.5 s.
const KILL_TIMEOUT: Duration = Duration::from_secs(6);
/// How long the channel may stay open after the kill before the stop is
/// reported as not confirmed.
pub(crate) const STOP_DRAIN: Duration = Duration::from_secs(3);
/// Output kept from a one-shot script such as the probe.
const MAX_ONESHOT_BYTES: usize = 256 * 1024;
/// stderr kept to explain a failure.
const MAX_STDERR_BYTES: usize = 512;

/// The preamble: the host's UTC offset and clock, then a check of what the
/// mode reads. `$1` is the mode (`journal`, `docker`, `file`, `window`);
/// `file` and `window` take the path as `$2`, `window` the byte count as
/// `$3`. The caller appends `exec <reader>` for every mode but `window`,
/// which reads the newest `$3` bytes with `dd` itself.
pub(crate) const READ_SCRIPT: &str = r#"printf '@@SV-CLOCK %s %s\n' "$(date +%z)" "$(date +%s)"
sv_m=$1
sv_state() {
  if [ ! -e "$1" ]; then echo notfound
  elif [ ! -r "$1" ]; then echo "denied:$(stat -L -c %U:%G:%a -- "$1" 2>/dev/null)"
  else echo ok; fi
}
case $sv_m in
journal)
  if ! command -v journalctl >/dev/null 2>&1; then printf '@@SV-STATE notinstalled\n'; exit 0; fi
  sv_j=notfound
  for sv_f in /var/log/journal/*/system.journal /run/log/journal/*/system.journal; do
    if [ -r "$sv_f" ]; then sv_j=ok; break; fi
    if [ -e "$sv_f" ]; then sv_j="denied:$(stat -c %U:%G:%a -- "$sv_f" 2>/dev/null)"; fi
  done
  if [ "$sv_j" != ok ]; then printf '@@SV-STATE %s\n' "$sv_j"; exit 0; fi ;;
docker)
  if ! command -v docker >/dev/null 2>&1; then printf '@@SV-STATE notinstalled\n'; exit 0; fi ;;
file|window)
  sv_s=$(sv_state "$2")
  if [ "$sv_s" != ok ]; then printf '@@SV-STATE %s\n' "$sv_s"; exit 0; fi ;;
esac
printf '@@SV-STATE ok\n'
if [ "$sv_m" = window ]; then
  sv_z=$(stat -L -c %s -- "$2") || exit 1
  sv_o=0
  if [ "$sv_z" -gt "$3" ]; then sv_o=$(( (sv_z - $3) / 4096 * 4096 )); fi
  printf '@@SV-SIZE %s %s\n' "$sv_z" "$sv_o"
  printf '@@SV-MAGIC %s\n@@SV-PID %s\n' "$(od -An -tx1 -N2 -- "$2" 2>/dev/null | tr -d ' ')" "$$"
  exec dd if="$2" bs=4096 skip=$((sv_o / 4096)) count=$(( (sv_z - sv_o + 4095) / 4096 ))
fi
printf '@@SV-PID %s\n' "$$"
"#;

/// Ends process `$1` if it is the SSH user's and named `$2`. Exits 0 when
/// it is gone (or was never there), 1 when it outlived KILL.
const KILL_SCRIPT: &str = r#"p=$1; c=$2
case $p in ''|*[!0-9]*) exit 2;; esac
[ "$p" -gt 1 ] || exit 2
alive() { [ -d "/proc/$p" ] && ! grep -q '^State:[[:space:]]*Z' "/proc/$p/status" 2>/dev/null; }
alive || exit 0
[ -O "/proc/$p" ] || exit 0
[ "$(cat "/proc/$p/comm" 2>/dev/null)" = "$c" ] || exit 0
kill -TERM "$p" 2>/dev/null
i=0
while alive && [ "$i" -lt 20 ]; do sleep 0.1; i=$((i + 1)); done
if alive; then kill -KILL "$p" 2>/dev/null; sleep 0.3; fi
alive && exit 1
exit 0
"#;

/// The control lines read before the data.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Head {
    /// The host's UTC offset in seconds and its clock, from `date`.
    pub utc_offset_secs: Option<i32>,
    pub host_now: Option<i64>,
    /// `ok`, `notfound`, `notinstalled` or `denied:<user>:<group>:<mode>`.
    pub state: Option<String>,
    /// A window read: the file's size and where the read starts.
    pub size: Option<(u64, u64)>,
    /// A window read: the file's first two bytes in hex (`1f8b` is gzip).
    pub magic: Option<String>,
    pub pid: Option<u32>,
    buf: Vec<u8>,
    done: bool,
}

impl Head {
    /// Takes control lines from `chunk` and returns the data after them.
    pub fn push<'a>(&mut self, chunk: &'a [u8]) -> &'a [u8] {
        if self.done {
            return chunk;
        }
        for (i, &b) in chunk.iter().enumerate() {
            if b != b'\n' {
                if self.buf.len() >= MAX_HEAD_BYTES {
                    // A broken preamble: take nothing as data.
                    self.done = true;
                    return &[];
                }
                self.buf.push(b);
                continue;
            }
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned();
            self.take(&line);
            if self.pid.is_some() {
                self.done = true;
                return &chunk[i + 1..];
            }
        }
        &[]
    }

    fn take(&mut self, line: &str) {
        let mut words = line.split(' ');
        match words.next() {
            Some("@@SV-CLOCK") => {
                self.utc_offset_secs = words.next().and_then(parse_offset);
                self.host_now = words.next().and_then(|w| w.parse().ok());
            }
            Some("@@SV-STATE") => self.state = words.next().map(str::to_string),
            Some("@@SV-SIZE") => {
                let size = words.next().and_then(|w| w.parse().ok());
                let start = words.next().and_then(|w| w.parse().ok());
                self.size = size.zip(start);
            }
            Some("@@SV-MAGIC") => self.magic = words.next().map(str::to_string),
            Some("@@SV-PID") => {
                self.pid = Some(words.next().and_then(|w| w.parse().ok()).unwrap_or(0));
            }
            _ => {}
        }
    }

    /// Why the reader did not start, from the state line.
    pub fn not_readable(&self, what: Program) -> Option<NotReadable> {
        let state = self.state.as_deref()?;
        state_reason(state, what)
    }
}

/// `+0700` or `-0330` as seconds.
fn parse_offset(word: &str) -> Option<i32> {
    let (sign, digits) = match word.as_bytes().first()? {
        b'+' => (1, &word[1..]),
        b'-' => (-1, &word[1..]),
        _ => return None,
    };
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: i32 = digits[..2].parse().ok()?;
    let minutes: i32 = digits[2..].parse().ok()?;
    Some(sign * (hours * 3600 + minutes * 60))
}

/// What a source reads with, for the kill check and the sentences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Program {
    Journal,
    Docker,
    File,
}

/// The reason in a state word, `None` for `ok`.
pub(crate) fn state_reason(state: &str, what: Program) -> Option<NotReadable> {
    match state {
        "ok" => None,
        "notfound" if what == Program::Journal => Some(NotReadable::NoJournal),
        "notfound" => Some(NotReadable::NotFound),
        "notinstalled" => Some(NotReadable::NotInstalled {
            program: match what {
                Program::Journal => "journalctl",
                Program::Docker => "docker",
                Program::File => "dd",
            }
            .to_string(),
        }),
        other => {
            let rest = other.strip_prefix("denied:").unwrap_or("");
            let mut parts = rest.split(':');
            let owner = parts.next().filter(|s| !s.is_empty()).map(str::to_string);
            let group = parts.next().filter(|s| !s.is_empty()).map(str::to_string);
            let mode = parts.next().and_then(|m| u32::from_str_radix(m, 8).ok());
            Some(match what {
                Program::Docker => NotReadable::NeedsDockerAccess,
                Program::Journal => NotReadable::NeedsJournalGroup { group },
                Program::File => NotReadable::Denied { owner, group, mode },
            })
        }
    }
}

/// How the remote program ended, as observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Closed {
    /// It ended by itself.
    Ended,
    /// The kill exec confirmed it gone and the channel closed.
    Killed,
    /// The channel closed after the stop, with no id to kill.
    AfterStop,
    /// Neither the kill nor the channel confirmed the end.
    NotConfirmed,
    /// The connection was lost.
    Lost,
}

/// What a read ended with.
#[derive(Debug, Clone)]
pub(crate) struct ReadEnd {
    pub head: Head,
    pub exit: Option<u32>,
    pub closed: Closed,
    pub stopped: bool,
    pub timed_out: bool,
    /// The first bytes of stderr, to explain a failure. Never logged.
    pub stderr: String,
}

/// Whether to go on reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    More,
    Stop,
}

/// One reader to run.
pub(crate) struct ReadSpec<'a> {
    pub script: String,
    pub args: Vec<String>,
    /// The kernel name of the reader after `exec`, for the kill check.
    pub comm: &'a str,
    pub timeout: Duration,
}

/// Runs `spec`, hands the data after the control lines to `on_data` with
/// the control lines read (`true` for stderr) and stops when `cancel` turns true, `on_data`
/// returns [`Flow::Stop`] or the time-out passes.
pub(crate) async fn read(
    conn: &Arc<SshConnection>,
    spec: ReadSpec<'_>,
    cancel: watch::Receiver<bool>,
    mut on_data: impl FnMut(&Head, bool, &[u8]) -> Flow,
) -> anyhow::Result<ReadEnd> {
    let stop_tx = Arc::new(watch::channel(false).0);
    let stop_rx = stop_tx.subscribe();
    let forward = tokio::spawn(forward_cancel(cancel, stop_tx.clone()));
    let pid = Arc::new(AtomicU32::new(0));
    let killed = Arc::new(AtomicBool::new(false));
    let stopped_at: Arc<Mutex<Option<Instant>>> = Arc::default();
    let mut head = Head::default();
    let mut stderr = Vec::new();
    let mut argv: Vec<&str> = vec!["sh", "-c", &spec.script, "sv-logs"];
    argv.extend(spec.args.iter().map(String::as_str));
    let stop = {
        let (conn, pid, killed) = (conn.clone(), pid.clone(), killed.clone());
        let stopped_at = stopped_at.clone();
        let comm = spec.comm.to_string();
        move || async move {
            let id = pid.load(Ordering::SeqCst);
            if id > 1 {
                killed.store(kill(&conn, id, &comm).await, Ordering::SeqCst);
            }
            *stopped_at.lock().unwrap() = Some(Instant::now());
        }
    };
    let report = conn
        .exec_stream(
            &argv,
            None,
            ExecLimits {
                timeout: spec.timeout,
                drain: STOP_DRAIN,
            },
            stop_rx,
            |event| {
                let (is_err, bytes) = match &event {
                    ExecEvent::Stdout(b) => (false, b.as_slice()),
                    ExecEvent::Stderr(b) => (true, b.as_slice()),
                };
                let data = if is_err {
                    let room = MAX_STDERR_BYTES.saturating_sub(stderr.len());
                    stderr.extend_from_slice(&bytes[..bytes.len().min(room)]);
                    if head.pid.is_none() {
                        return;
                    }
                    bytes
                } else {
                    let data = head.push(bytes);
                    if let Some(id) = head.pid {
                        pid.store(id, Ordering::SeqCst);
                    }
                    data
                };
                if !data.is_empty() && on_data(&head, is_err, data) == Flow::Stop {
                    stop_tx.send_replace(true);
                }
            },
            stop,
        )
        .await;
    forward.abort();
    let report = report?;
    let stop_time = *stopped_at.lock().unwrap();
    let (exit, stopped, timed_out) = match report.end {
        ExecEnd::Exited(code) => (Some(code), false, false),
        ExecEnd::Cancelled => (None, true, false),
        ExecEnd::TimedOut => (None, true, true),
        ExecEnd::Signalled(_) | ExecEnd::Lost => (None, false, false),
    };
    let closed = match (report.end, stop_time) {
        (ExecEnd::Lost, _) => Closed::Lost,
        (_, None) => Closed::Ended,
        (_, Some(at)) => {
            let channel_closed = at.elapsed() < STOP_DRAIN;
            match (killed.load(Ordering::SeqCst), channel_closed) {
                (true, true) => Closed::Killed,
                (false, true) => Closed::AfterStop,
                _ => Closed::NotConfirmed,
            }
        }
    };
    Ok(ReadEnd {
        head,
        exit,
        closed,
        stopped,
        timed_out,
        stderr: String::from_utf8_lossy(&stderr).trim().to_string(),
    })
}

/// Passes a cancel from outside to the exec's own stop switch, until the
/// exec ends.
async fn forward_cancel(mut cancel: watch::Receiver<bool>, stop: Arc<watch::Sender<bool>>) {
    tokio::select! {
        result = cancel.wait_for(|c| *c) => {
            if result.is_ok() {
                stop.send_replace(true);
            }
        }
        _ = stop.closed() => {}
    }
}

/// Ends process `pid` named `comm`; true when it is confirmed gone.
async fn kill(conn: &SshConnection, pid: u32, comm: &str) -> bool {
    let pid = pid.to_string();
    let report = conn
        .exec_stream(
            &["sh", "-c", KILL_SCRIPT, "sv-kill", &pid, comm],
            None,
            ExecLimits {
                timeout: KILL_TIMEOUT,
                drain: Duration::from_secs(1),
            },
            watch::channel(false).1,
            |_| {},
            || async {},
        )
        .await;
    matches!(report.map(|r| r.end), Ok(ExecEnd::Exited(0)))
}

/// Runs a fixed script with positional `args` and returns its stdout (at
/// most 256 KiB). For the probe; it ends by itself.
pub(crate) async fn oneshot(
    conn: &SshConnection,
    script: &str,
    args: &[String],
    timeout: Duration,
    cancel: watch::Receiver<bool>,
) -> anyhow::Result<String> {
    let mut argv: Vec<&str> = vec!["sh", "-c", script, "sv-probe"];
    argv.extend(args.iter().map(String::as_str));
    let mut out = Vec::new();
    conn.exec_stream(
        &argv,
        None,
        ExecLimits {
            timeout,
            drain: Duration::from_secs(1),
        },
        cancel,
        |event| {
            if let ExecEvent::Stdout(bytes) = event {
                let room = MAX_ONESHOT_BYTES.saturating_sub(out.len());
                out.extend_from_slice(&bytes[..bytes.len().min(room)]);
            }
        },
        || async {},
    )
    .await?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_lines_end_at_the_process_id_and_the_rest_is_data() {
        let mut head = Head::default();
        let first = head.push(b"@@SV-CLOCK +0700 1700000000\n@@SV-STA");
        assert!(first.is_empty());
        let rest = head.push(b"TE ok\n@@SV-PID 4242\n@@SV-PID 1\nline one\n");
        assert_eq!(rest, b"@@SV-PID 1\nline one\n");
        assert_eq!(head.utc_offset_secs, Some(7 * 3600));
        assert_eq!(head.host_now, Some(1_700_000_000));
        assert_eq!(head.state.as_deref(), Some("ok"));
        assert_eq!(head.pid, Some(4242));
        assert_eq!(head.push(b"more"), b"more");
    }

    #[test]
    fn a_denied_state_names_the_group_that_would_grant_it() {
        let reason = state_reason("denied:www-data:adm:640", Program::File);
        assert_eq!(
            reason,
            Some(NotReadable::Denied {
                owner: Some("www-data".into()),
                group: Some("adm".into()),
                mode: Some(0o640),
            })
        );
        assert_eq!(parse_offset("-0330"), Some(-(3 * 3600 + 30 * 60)));
        assert_eq!(parse_offset("0700"), None);
    }
}
