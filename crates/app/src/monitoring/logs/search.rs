//! The bounded search of MON-IMPL-17: one exec per source, the output fed
//! chunk by chunk through the line reader and the query, the newest
//! matches kept, sources merged by time.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use senvakara_adapters_ssh::SshConnection;
use senvakara_monitor_core::logline::{LineReader, LineSplitter, LogLine, Origin, Position};
use senvakara_monitor_core::logline::{Stream, Timestamp};
use senvakara_monitor_core::logquery::{search, Histogram, Query, SearchLimits, TimeRange};
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinSet;

use super::reader::{line_reader, search_plan, window_bytes, Planned};
use super::remote::{self, Closed, Flow, Head, Program, ReadSpec};
use super::views::{
    Cut, HistogramView, LogSourceView, NotReadable, Resume, SearchEvent, SourceOutcome,
};
use super::{now, origin_of, sources, PAGE_LINES};
use crate::sink::Sink;
use crate::App;

/// Journal entries or container lines asked of one source.
pub const SEARCH_LINE_CAP: usize = 20_000;
/// Time budget of one source's exec.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(30);
/// Sources of one host read at once, under the scheduler's budget.
pub(super) const MAX_READS_PER_HOST: usize = 2;
/// Buckets of the histogram.
pub(super) const HISTOGRAM_BUCKETS: usize = 60;

/// One search, checked.
pub(super) struct Job {
    pub app: Arc<App>,
    pub query: Arc<Query>,
    pub range: TimeRange,
    pub max_results: usize,
    pub line_cap: usize,
    pub byte_cap: u64,
    pub per_host: usize,
    pub resume: BTreeMap<(String, String), Resume>,
    pub cancel: watch::Receiver<bool>,
    pub sink: Sink<SearchEvent>,
}

/// What one source gave.
struct Found {
    outcome: SourceOutcome,
    lines: VecDeque<LogLine>,
    left_out: usize,
    histogram: Option<Histogram>,
}

/// Runs the search and sends its events; `Done` is the last.
pub(super) async fn run(job: Job, items: BTreeMap<String, Vec<sources::Item>>) {
    let job = Arc::new(job);
    let mut hosts = JoinSet::new();
    for (host_id, items) in items {
        hosts.spawn(host_search(job.clone(), host_id, items));
    }
    let mut found = Vec::new();
    while let Some(result) = hosts.join_next().await {
        found.extend(result.unwrap_or_default());
    }
    finish(&job, found);
}

async fn host_search(job: Arc<Job>, host_id: String, items: Vec<sources::Item>) -> Vec<Found> {
    let views = sources::resolve(&job.app, &host_id, &items, job.cancel.clone()).await;
    let mut out = Vec::new();
    let mut reads = JoinSet::new();
    let permits = Arc::new(Semaphore::new(job.per_host));
    let conn = match views.iter().any(|v| v.not_readable.is_none()) {
        true => job.app.state.live(&host_id),
        false => None,
    };
    for view in views {
        let readable = view.not_readable.is_none();
        match (&conn, readable) {
            (Some(conn), true) => {
                let (job, conn, permits) = (job.clone(), conn.clone(), permits.clone());
                reads.spawn(async move {
                    let _permit = permits.acquire_owned().await;
                    read_source(&job, &conn, &view).await
                });
            }
            _ => {
                let reason = view.not_readable.clone().unwrap_or(NotReadable::Failed {
                    message: "the host's connection closed".into(),
                });
                let found = not_read(&view, reason);
                (job.sink)(SearchEvent::Source {
                    outcome: found.outcome.clone(),
                });
                out.push(found);
            }
        }
    }
    while let Some(result) = reads.join_next().await {
        if let Ok(found) = result {
            (job.sink)(SearchEvent::Source {
                outcome: found.outcome.clone(),
            });
            out.push(found);
        }
    }
    out
}

fn outcome(view: &LogSourceView) -> SourceOutcome {
    SourceOutcome {
        host_id: view.host_id.clone(),
        key: view.spec.key(),
        label: view.label.clone(),
        scanned: 0,
        matched: 0,
        unreadable: 0,
        cut: None,
        resume: None,
        not_readable: None,
        reason: None,
        cancelled: false,
        reader_closed: true,
    }
}

fn not_read(view: &LogSourceView, reason: NotReadable) -> Found {
    let mut outcome = outcome(view);
    outcome.reason = Some(reason.sentence());
    outcome.not_readable = Some(reason);
    Found {
        outcome,
        lines: VecDeque::new(),
        left_out: 0,
        histogram: None,
    }
}

/// The lines of one stream of a source.
struct Lane {
    splitter: LineSplitter,
    reader: LineReader,
}

/// Feeds one source's output through the reader and the query.
struct Feed<'a> {
    job: &'a Job,
    view: &'a LogSourceView,
    plan: &'a Planned,
    origin: Origin,
    lanes: [Option<Lane>; 2],
    histogram: Histogram,
    lines: VecDeque<LogLine>,
    left_out: usize,
    scanned: usize,
    unreadable: usize,
    raw_lines: usize,
    bytes: u64,
    oldest: Option<Timestamp>,
    position: Option<Position>,
    cut: Option<Cut>,
}

impl Feed<'_> {
    fn take(&mut self, head: &Head, is_err: bool, mut data: &[u8]) -> Flow {
        if is_err && self.plan.program != Program::Docker {
            return Flow::More;
        }
        self.bytes += data.len() as u64;
        if self.bytes > self.job.byte_cap {
            self.cut = Some(Cut::Bytes);
            return Flow::Stop;
        }
        if let Some(end) = self.plan.file_end {
            let room = end.saturating_sub(self.plan.file_start + self.plan.discard);
            let before = self.bytes - data.len() as u64;
            let keep = room.saturating_sub(before).min(data.len() as u64);
            data = &data[..keep as usize];
        }
        let lane = usize::from(is_err);
        if self.lanes[lane].is_none() {
            let stream = match (self.plan.program, is_err) {
                (Program::Docker, false) => Some(Stream::Stdout),
                (Program::Docker, true) => Some(Stream::Stderr),
                _ => None,
            };
            let reader = line_reader(
                &self.view.spec,
                self.origin.clone(),
                head,
                self.plan,
                stream,
                now(),
            );
            let mut splitter = LineSplitter::new();
            splitter.skip(self.plan.discard);
            self.lanes[lane] = Some(Lane { splitter, reader });
        }
        let Some(lane) = self.lanes[lane].as_mut() else {
            return Flow::More;
        };
        let raws = lane.splitter.push(data);
        self.feed(lane_index(is_err), raws);
        Flow::More
    }

    fn feed(&mut self, lane: usize, raws: Vec<senvakara_monitor_core::logline::RawLine>) {
        let Some(Lane { reader, .. }) = self.lanes[lane].as_mut() else {
            return;
        };
        self.raw_lines += raws.len();
        if self.oldest.is_none() {
            if let Some(first) = raws.first() {
                self.oldest = reader.clone().read(first).ok().map(|l| l.time);
            }
        }
        let limits = SearchLimits {
            max_scanned: usize::MAX,
            max_results: usize::MAX,
        };
        let page = search(
            raws,
            reader,
            &self.job.query,
            self.job.range,
            limits,
            Some(&mut self.histogram),
        );
        self.scanned += page.scanned;
        self.unreadable += page.unreadable;
        if page.resume.is_some() {
            self.position = page.resume;
        }
        for line in page.lines {
            if self.lines.len() >= self.job.max_results {
                self.lines.pop_front();
                self.left_out += 1;
            }
            self.lines.push_back(line);
        }
    }
}

fn lane_index(is_err: bool) -> usize {
    usize::from(is_err)
}

async fn read_source(job: &Job, conn: &Arc<SshConnection>, view: &LogSourceView) -> Found {
    let resume = job.resume.get(&(view.host_id.clone(), view.spec.key()));
    let window = window_bytes(job.byte_cap);
    let plan = match search_plan(&view.spec, job.range, job.line_cap, window, resume) {
        Ok(plan) => plan,
        Err(message) => return not_read(view, NotReadable::Refused { message }),
    };
    let mut feed = Feed {
        job,
        view,
        plan: &plan,
        origin: origin_of(&job.app, view),
        lanes: [None, None],
        histogram: Histogram::new(job.range, HISTOGRAM_BUCKETS),
        lines: VecDeque::new(),
        left_out: 0,
        scanned: 0,
        unreadable: 0,
        raw_lines: 0,
        bytes: 0,
        oldest: None,
        position: None,
        cut: None,
    };
    let spec = ReadSpec {
        script: plan.script.clone(),
        args: plan.args.clone(),
        comm: plan.comm,
        timeout: SOURCE_TIMEOUT,
    };
    let end = remote::read(conn, spec, job.cancel.clone(), |head, is_err, data| {
        feed.take(head, is_err, data)
    })
    .await;
    let end = match end {
        Ok(end) => end,
        Err(e) => {
            let message = crate::state::to_core("read the log", e).message;
            return not_read(view, NotReadable::Failed { message });
        }
    };
    if let Some(reason) = end.head.not_readable(plan.program) {
        return not_read(view, reason);
    }
    if end.exit.is_some_and(|code| code != 0) && feed.raw_lines == 0 {
        return not_read(view, failure(plan.program, &end.stderr));
    }
    // The last line has no newline when the reader ended by itself.
    if feed.cut.is_none() && !end.stopped {
        for lane in 0..2 {
            let last = feed.lanes[lane]
                .as_mut()
                .and_then(|l| std::mem::replace(&mut l.splitter, LineSplitter::new()).finish());
            if let Some(last) = last {
                feed.feed(lane, vec![last]);
            }
        }
    }
    if end.timed_out {
        feed.cut = Some(Cut::Time);
    }
    let mut outcome = outcome(view);
    outcome.cancelled = end.stopped && !end.timed_out && feed.cut.is_none();
    outcome.reader_closed = matches!(
        end.closed,
        Closed::Ended | Closed::Killed | Closed::AfterStop
    );
    let older = match plan.program {
        Program::File => {
            let start = end.head.size.map_or(plan.file_start, |(_, s)| s);
            (start > 0).then_some(Resume::BeforeOffset { offset: start })
        }
        _ => (feed.raw_lines >= job.line_cap)
            .then_some(feed.oldest)
            .flatten()
            .map(|end| Resume::OlderThan { end }),
    };
    (outcome.cut, outcome.resume) = match (feed.cut, older) {
        (Some(cut), _) => (
            Some(cut),
            feed.position.clone().map(|p| Resume::After { position: p }),
        ),
        (None, Some(older)) if !outcome.cancelled => (Some(Cut::Older), Some(older)),
        _ => (None, None),
    };
    outcome.scanned = feed.scanned;
    outcome.matched = feed.lines.len() + feed.left_out;
    outcome.unreadable = feed.unreadable;
    crate::logging::info(&format!(
        "monitoring logs: a source read {} lines, matched {}, cut {:?}, closed {:?}",
        outcome.scanned, outcome.matched, outcome.cut, end.closed
    ));
    Found {
        outcome,
        lines: feed.lines,
        left_out: feed.left_out,
        histogram: Some(feed.histogram),
    }
}

/// Why a reader that printed nothing failed, from its stderr.
pub(super) fn failure(program: Program, stderr: &str) -> NotReadable {
    let lower = stderr.to_ascii_lowercase();
    match program {
        Program::Docker if lower.contains("permission denied") => NotReadable::NeedsDockerAccess,
        Program::Docker if lower.contains("no such container") => NotReadable::Gone,
        Program::Journal if lower.contains("insufficient permissions") => {
            NotReadable::NeedsJournalGroup { group: None }
        }
        _ => NotReadable::Failed {
            message: stderr
                .lines()
                .rfind(|l| !l.trim().is_empty())
                .unwrap_or("the reader failed")
                .chars()
                .take(200)
                .collect(),
        },
    }
}

/// Merges the sources by time, keeps the newest `max_results`, and sends
/// the pages, the histogram and `Done`.
fn finish(job: &Job, found: Vec<Found>) {
    let mut left_out = 0;
    let mut truncated = false;
    let mut lines = Vec::new();
    let mut counts: Vec<Vec<u64>> = Vec::new();
    let mut first: Option<&Histogram> = None;
    for f in &found {
        left_out += f.left_out;
        truncated |= f.outcome.cut.is_some();
        lines.extend(f.lines.iter().cloned());
        if let Some(h) = &f.histogram {
            first.get_or_insert(h);
            for (i, bucket) in h.counts().iter().enumerate() {
                if counts.len() <= i {
                    counts.push(vec![0; bucket.len()]);
                }
                for (sum, n) in counts[i].iter_mut().zip(bucket) {
                    *sum += n;
                }
            }
        }
    }
    lines.sort_by_key(|l| l.time);
    if lines.len() > job.max_results {
        left_out += lines.len() - job.max_results;
        lines.drain(..lines.len() - job.max_results);
    }
    for page in lines.chunks(PAGE_LINES) {
        if !(job.sink)(SearchEvent::Page {
            lines: page.to_vec(),
        }) {
            break;
        }
    }
    if let Some(h) = first {
        (job.sink)(SearchEvent::Histogram {
            histogram: HistogramView {
                start: h.bucket_start(0),
                bucket_nanos: h.bucket_width_nanos(),
                levels: senvakara_monitor_core::logline::Level::ALL.to_vec(),
                counts,
            },
        });
    }
    let cancelled = *job.cancel.borrow();
    (job.sink)(SearchEvent::Done {
        left_out,
        truncated: truncated || left_out > 0,
        cancelled,
    });
}
