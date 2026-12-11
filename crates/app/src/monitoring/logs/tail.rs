//! The live tail of MON-IMPL-18: one following exec per source until the
//! run is stopped or the section leaves the screen.
//!
//! - Lines go through a bounded queue of [`TAIL_QUEUE`] lines; when the
//!   desktop falls behind, new lines are dropped and counted, and a
//!   `Dropped` event comes before the next batch.
//! - A reader that ends by itself (a container stopped or made again) is
//!   started again by name after 1 s, doubling to at most 30 s: journald
//!   after its last cursor, Docker from its last line's time (a line of
//!   that same second may come twice), files with `tail -F`, which follows
//!   a rotation by itself.
//! - A stop kills every reader by process id: TERM, KILL after about 2 s,
//!   then at most [`super::remote::STOP_DRAIN`] for the channel to close:
//!   every remote process is gone within [`TAIL_STOP_BOUND`].

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use senvakara_adapters_ssh::SshConnection;
use senvakara_monitor_core::logline::{LineReader, LineSplitter, LogLine, Position, Stream};
use senvakara_monitor_core::logquery::Query;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use super::reader::{follow_plan, line_reader};
use super::remote::{self, Closed, Flow, Program, ReadSpec};
use super::search::failure;
use super::views::{LogSourceView, NotReadable, TailEvent, TailState};
use super::{now, origin_of, sources, PAGE_LINES};
use crate::monitoring::scheduler::Access;
use crate::sink::Sink;
use crate::App;

/// Lines waiting for the desktop.
pub const TAIL_QUEUE: usize = 2_000;
/// How often queued lines are sent.
const TAIL_FLUSH: Duration = Duration::from_millis(250);
const REATTACH_FIRST: Duration = Duration::from_secs(1);
const REATTACH_MAX: Duration = Duration::from_secs(30);
/// A follow's exec deadline; it is then started again after its cursor.
const FOLLOW_TIMEOUT: Duration = Duration::from_secs(12 * 3600);
/// The longest a stop takes: the kill exec's time-out (6 s) and the
/// channel drain (3 s).
pub const TAIL_STOP_BOUND: Duration = Duration::from_secs(9);

/// One tail, checked.
pub(super) struct Job {
    pub app: Arc<App>,
    pub query: Option<Arc<Query>>,
    pub stop: Arc<watch::Sender<bool>>,
    pub sink: Sink<TailEvent>,
}

/// Shared by the readers of one tail.
struct Shared {
    job: Job,
    queue: mpsc::Sender<LogLine>,
    dropped: Arc<AtomicU64>,
    all_closed: AtomicBool,
}

/// Runs the tail until it is stopped; `Ended` is the last event.
pub(super) async fn run(job: Job, items: std::collections::BTreeMap<String, Vec<sources::Item>>) {
    let (queue, lines) = mpsc::channel(TAIL_QUEUE);
    let shared = Arc::new(Shared {
        job,
        queue,
        dropped: Arc::default(),
        all_closed: AtomicBool::new(true),
    });
    let deliver = tokio::spawn(deliver(
        shared.job.sink.clone(),
        shared.dropped.clone(),
        shared.job.stop.clone(),
        lines,
    ));
    let mut hosts = JoinSet::new();
    for (host_id, items) in items {
        hosts.spawn(host_tail(shared.clone(), host_id, items));
    }
    while hosts.join_next().await.is_some() {}
    let all_closed = shared.all_closed.load(Ordering::SeqCst);
    let sink = shared.job.sink.clone();
    // The queue closes once the last sender is gone.
    drop(shared);
    let _ = deliver.await;
    sink(TailEvent::Ended { all_closed });
}

/// Sends queued lines in batches, a `Dropped` count first when lines were
/// dropped since the last batch.
async fn deliver(
    sink: Sink<TailEvent>,
    dropped: Arc<AtomicU64>,
    stop: Arc<watch::Sender<bool>>,
    mut lines: mpsc::Receiver<LogLine>,
) {
    let mut batch = Vec::new();
    loop {
        let more = match tokio::time::timeout(TAIL_FLUSH, lines.recv()).await {
            Ok(Some(line)) => {
                batch.push(line);
                while batch.len() < PAGE_LINES {
                    match lines.try_recv() {
                        Ok(line) => batch.push(line),
                        Err(_) => break,
                    }
                }
                true
            }
            Ok(None) => false,
            Err(_) => true,
        };
        let count = dropped.swap(0, Ordering::SeqCst);
        let mut alive = true;
        if count > 0 {
            alive &= sink(TailEvent::Dropped { count });
        }
        if !batch.is_empty() {
            alive &= sink(TailEvent::Lines {
                lines: std::mem::take(&mut batch),
            });
        }
        if !alive {
            stop.send_replace(true);
        }
        if !more {
            return;
        }
    }
}

async fn host_tail(shared: Arc<Shared>, host_id: String, items: Vec<sources::Item>) {
    let app = shared.job.app.clone();
    let views = sources::resolve(&app, &host_id, &items, shared.job.stop.subscribe()).await;
    let mut follows = JoinSet::new();
    for view in views {
        if let Some(reason) = view.not_readable.clone() {
            send_state(&shared, &view, not_readable(reason));
            continue;
        }
        follows.spawn(follow(shared.clone(), view));
    }
    while follows.join_next().await.is_some() {}
}

fn not_readable(reason: NotReadable) -> TailState {
    TailState::NotReadable {
        reason: reason.sentence(),
        not_readable: reason,
    }
}

fn send_state(shared: &Shared, view: &LogSourceView, state: TailState) {
    (shared.job.sink)(TailEvent::Source {
        host_id: view.host_id.clone(),
        key: view.spec.key(),
        label: view.label.clone(),
        state,
    });
}

/// Where the last attach got to, to start again after it.
#[derive(Default)]
struct Mark {
    cursor: Option<String>,
    time: Option<senvakara_monitor_core::logline::Timestamp>,
    lines: u64,
}

/// Follows one source until the tail stops.
async fn follow(shared: Arc<Shared>, view: LogSourceView) {
    let mut stop = shared.job.stop.subscribe();
    let mut backoff = REATTACH_FIRST;
    let mut mark = Mark::default();
    let started = now();
    let mut closed = true;
    loop {
        if *stop.borrow() {
            break;
        }
        let since = mark.time.unwrap_or(started);
        let plan = match follow_plan(&view.spec, since, mark.cursor.as_deref()) {
            Ok(plan) => plan,
            Err(message) => {
                send_state(
                    &shared,
                    &view,
                    not_readable(NotReadable::Refused { message }),
                );
                return;
            }
        };
        let conn = match connection(&shared.job.app, &view.host_id).await {
            Some(conn) => conn,
            None => {
                closed &= wait(&shared, &view, &mut stop, &mut backoff).await;
                continue;
            }
        };
        send_state(&shared, &view, TailState::Following);
        let before = mark.lines;
        let end = attach(&shared, &conn, &view, &plan, &mut mark).await;
        let end = match end {
            Ok(end) => end,
            Err(_) if *stop.borrow() => break,
            Err(_) => {
                closed &= wait(&shared, &view, &mut stop, &mut backoff).await;
                continue;
            }
        };
        if let Some(reason) = end.head.not_readable(plan.program) {
            send_state(&shared, &view, not_readable(reason));
            return;
        }
        if end.stopped && !end.timed_out {
            closed = matches!(
                end.closed,
                Closed::Killed | Closed::AfterStop | Closed::Ended
            );
            break;
        }
        let failed = end.exit.is_some_and(|c| c != 0) && mark.lines == before;
        if failed {
            let reason = failure(plan.program, &end.stderr);
            if !matches!(reason, NotReadable::Gone | NotReadable::Failed { .. }) {
                send_state(&shared, &view, not_readable(reason));
                return;
            }
        }
        if mark.lines > before {
            backoff = REATTACH_FIRST;
        }
        closed &= wait(&shared, &view, &mut stop, &mut backoff).await;
    }
    if !closed {
        shared.all_closed.store(false, Ordering::SeqCst);
    }
    send_state(&shared, &view, TailState::Stopped);
}

/// The host's connection, made again when it was lost; never prompts.
async fn connection(app: &Arc<App>, host_id: &str) -> Option<Arc<SshConnection>> {
    if let Some(conn) = app.state.live(host_id) {
        return Some(conn);
    }
    match crate::monitoring::collect::access(app, host_id) {
        Access::Ready => app.state.connection(host_id).await.ok(),
        Access::NeedsUser(_) => None,
    }
}

/// Waits the back-off before the next attach, or until the tail stops.
/// Nothing runs on the host meanwhile, so it returns true: nothing is
/// left open.
async fn wait(
    shared: &Shared,
    view: &LogSourceView,
    stop: &mut watch::Receiver<bool>,
    backoff: &mut Duration,
) -> bool {
    send_state(
        shared,
        view,
        TailState::Reattaching {
            after_ms: backoff.as_millis() as u64,
        },
    );
    let _ = tokio::time::timeout(*backoff, stop.wait_for(|s| *s)).await;
    *backoff = (*backoff * 2).min(REATTACH_MAX);
    true
}

/// One following exec; lines go to the queue.
async fn attach(
    shared: &Shared,
    conn: &Arc<SshConnection>,
    view: &LogSourceView,
    plan: &super::reader::Planned,
    mark: &mut Mark,
) -> anyhow::Result<remote::ReadEnd> {
    let origin = origin_of(&shared.job.app, view);
    let mut lanes: [Option<(LineSplitter, LineReader)>; 2] = [None, None];
    let spec = ReadSpec {
        script: plan.script.clone(),
        args: plan.args.clone(),
        comm: plan.comm,
        timeout: FOLLOW_TIMEOUT,
    };
    remote::read(
        conn,
        spec,
        shared.job.stop.subscribe(),
        |head, is_err, data| {
            if is_err && plan.program != Program::Docker {
                return Flow::More;
            }
            let lane = usize::from(is_err);
            let (splitter, reader) = lanes[lane].get_or_insert_with(|| {
                let stream = match (plan.program, is_err) {
                    (Program::Docker, false) => Some(Stream::Stdout),
                    (Program::Docker, true) => Some(Stream::Stderr),
                    _ => None,
                };
                let reader = line_reader(&view.spec, origin.clone(), head, plan, stream, now());
                (LineSplitter::new(), reader)
            });
            for raw in splitter.push(data) {
                let Ok(line) = reader.read(&raw) else {
                    continue;
                };
                mark.lines += 1;
                mark.time = Some(line.time);
                if let Position::Cursor(cursor) = &line.position {
                    mark.cursor = Some(cursor.clone());
                }
                if shared.job.query.as_ref().is_some_and(|q| !q.matches(&line)) {
                    continue;
                }
                if shared.queue.try_send(line).is_err() {
                    shared.dropped.fetch_add(1, Ordering::SeqCst);
                }
            }
            Flow::More
        },
    )
    .await
}
