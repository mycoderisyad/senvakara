//! When checks run: one scheduler thread and a fixed pool of workers.
//!
//! The scheduler wakes at least once a second, hands due checks to the
//! workers through a bounded queue and never runs a check twice at once. A
//! check that finds the queue full is recorded as not run ("the hub is
//! behind") instead of piling up. Heartbeats are judged and the store is
//! maintained from the same thread.

use std::collections::HashSet;
use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use senvakara_monitor_core::protocol::{CheckSpec, Target};
use senvakara_monitor_core::uptime::CheckResult;

use super::Measured;
use crate::hub::Hub;

/// Checks waiting for a worker at most.
const QUEUE: usize = 32;
/// Stack of a check worker: a TLS handshake and an HTTP exchange.
const WORKER_STACK: usize = 512 * 1024;
const SCHEDULER_STACK: usize = 256 * 1024;
/// The longest the scheduler sleeps.
const TICK_MS: i64 = 1_000;

/// Due times of the checks that run on an interval.
#[derive(Debug, Default)]
pub(crate) struct Schedule {
    entries: Vec<Entry>,
    running: HashSet<String>,
}

#[derive(Debug)]
struct Entry {
    spec: Arc<CheckSpec>,
    due_ms: i64,
}

impl Schedule {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Takes a new set. A check that keeps its id and interval keeps its
    /// due time; a new one is spread over its first interval by its
    /// position, so a set pushed at once does not all run at once. A
    /// paused check is left out until it is resumed.
    pub(crate) fn reload(&mut self, specs: Vec<CheckSpec>, now_ms: i64) {
        let old = std::mem::take(&mut self.entries);
        for (position, spec) in specs.into_iter().enumerate() {
            if spec.paused || matches!(spec.target, Target::Heartbeat { .. }) {
                continue;
            }
            let interval = interval_ms(&spec);
            let kept = old.iter().find(|entry| {
                entry.spec.id == spec.id && entry.spec.interval_secs == spec.interval_secs
            });
            let due_ms = match kept {
                Some(entry) => entry.due_ms,
                None => now_ms + (position as i64 * 1_000) % interval,
            };
            self.entries.push(Entry {
                spec: Arc::new(spec),
                due_ms,
            });
        }
    }

    /// The checks due at `now_ms` that are not running; they count as
    /// running until [`Schedule::finished`].
    pub(crate) fn due(&mut self, now_ms: i64) -> Vec<Arc<CheckSpec>> {
        let mut due = Vec::new();
        for entry in &mut self.entries {
            if entry.due_ms > now_ms || self.running.contains(&entry.spec.id) {
                continue;
            }
            let interval = interval_ms(&entry.spec);
            // A late check runs once and keeps its rhythm.
            let behind = (now_ms - entry.due_ms) / interval;
            entry.due_ms += (behind + 1) * interval;
            self.running.insert(entry.spec.id.clone());
            due.push(Arc::clone(&entry.spec));
        }
        due
    }

    pub(crate) fn finished(&mut self, id: &str) {
        self.running.remove(id);
    }

    /// Milliseconds until the next check is due, at most a tick.
    pub(crate) fn wait_ms(&self, now_ms: i64) -> i64 {
        self.entries
            .iter()
            .map(|entry| entry.due_ms - now_ms)
            .min()
            .unwrap_or(TICK_MS)
            .clamp(10, TICK_MS)
    }
}

fn interval_ms(spec: &CheckSpec) -> i64 {
    i64::from(spec.interval_secs.max(1)) * 1_000
}

/// Starts the scheduler and `workers` check workers.
///
/// Fails when a thread cannot be started.
pub(crate) fn start(hub: Arc<Hub>, workers: usize) -> io::Result<()> {
    let (jobs, queue) = mpsc::sync_channel::<Arc<CheckSpec>>(QUEUE);
    let (done, finished) = mpsc::channel::<String>();
    let queue = Arc::new(Mutex::new(queue));
    for _ in 0..workers.max(1) {
        let (hub, queue, done) = (Arc::clone(&hub), Arc::clone(&queue), done.clone());
        thread::Builder::new()
            .name("check".into())
            .stack_size(WORKER_STACK)
            .spawn(move || work(&hub, &queue, &done))?;
    }
    thread::Builder::new()
        .name("check-scheduler".into())
        .stack_size(SCHEDULER_STACK)
        .spawn(move || schedule(&hub, &jobs, &finished))?;
    Ok(())
}

fn work(hub: &Hub, queue: &Mutex<Receiver<Arc<CheckSpec>>>, done: &mpsc::Sender<String>) {
    loop {
        let next = queue.lock().unwrap().recv();
        let Ok(spec) = next else {
            return;
        };
        let measured = super::run(&spec, &hub.net, hub.now_ms());
        hub.record(&spec.id, measured);
        if done.send(spec.id.clone()).is_err() {
            return;
        }
    }
}

fn schedule(hub: &Hub, jobs: &SyncSender<Arc<CheckSpec>>, finished: &Receiver<String>) {
    let mut schedule = Schedule::new();
    let mut generation = None;
    loop {
        let now = hub.now_ms();
        let current = hub.generation();
        if generation != Some(current) {
            generation = Some(current);
            schedule.reload(hub.check_specs(), now);
        }
        for spec in schedule.due(now) {
            match jobs.try_send(spec) {
                Ok(()) => {}
                Err(TrySendError::Full(spec)) => {
                    schedule.finished(&spec.id);
                    let skipped =
                        CheckResult::not_run(now, "the hub is behind; this run was skipped");
                    hub.record(
                        &spec.id,
                        Measured {
                            result: skipped,
                            days_left: None,
                        },
                    );
                }
                Err(TrySendError::Disconnected(_)) => return,
            }
        }
        hub.on_tick(now);
        let wait = Duration::from_millis(schedule.wait_ms(hub.now_ms()) as u64);
        match finished.recv_timeout(wait) {
            Ok(id) => schedule.finished(&id),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while let Ok(id) = finished.try_recv() {
            schedule.finished(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(id: &str, interval: u32) -> CheckSpec {
        serde_json::from_value(json!({
            "id": id,
            "interval_secs": interval,
            "target": {"type": "tcp", "host": "e.org", "port": 1}
        }))
        .unwrap()
    }

    fn ids(due: &[Arc<CheckSpec>]) -> Vec<&str> {
        due.iter().map(|spec| spec.id.as_str()).collect()
    }

    #[test]
    fn checks_run_on_their_interval_and_never_twice_at_once() {
        let mut schedule = Schedule::new();
        schedule.reload(vec![spec("a", 60), spec("b", 30)], 0);
        assert_eq!(ids(&schedule.due(0)), ["a"]);
        assert_eq!(ids(&schedule.due(1_000)), ["b"], "spread by position");
        assert!(schedule.due(31_000).is_empty(), "b still running");
        schedule.finished("b");
        assert_eq!(ids(&schedule.due(31_000)), ["b"]);
        schedule.finished("a");
        schedule.finished("b");
        assert!(schedule.due(59_999).is_empty());
        assert_eq!(ids(&schedule.due(60_000)), ["a"]);
    }

    #[test]
    fn a_late_check_runs_once_and_keeps_its_rhythm() {
        let mut schedule = Schedule::new();
        schedule.reload(vec![spec("a", 60)], 0);
        schedule.due(0);
        schedule.finished("a");
        assert_eq!(schedule.due(200_000).len(), 1);
        schedule.finished("a");
        assert!(schedule.due(239_999).is_empty());
        assert_eq!(schedule.due(240_000).len(), 1);
    }

    #[test]
    fn a_reload_keeps_due_times_and_leaves_heartbeats_out() {
        let mut schedule = Schedule::new();
        schedule.reload(vec![spec("a", 60)], 0);
        schedule.due(0);
        schedule.finished("a");
        let beat: CheckSpec = serde_json::from_value(json!({
            "id": "beat",
            "target": {"type": "heartbeat", "period_secs": 60}
        }))
        .unwrap();
        schedule.reload(vec![spec("a", 60), beat, spec("new", 60)], 10_000);
        assert!(schedule.due(10_000).is_empty(), "a is due at 60 s");
        assert_eq!(ids(&schedule.due(12_000)), ["new"]);
        assert_eq!(schedule.wait_ms(12_000), 1_000);
        assert_eq!(schedule.wait_ms(59_995), 10);
    }

    #[test]
    fn a_paused_check_does_not_run_until_it_is_resumed() {
        let mut schedule = Schedule::new();
        let mut paused = spec("a", 60);
        paused.paused = true;
        schedule.reload(vec![paused, spec("b", 60)], 0);
        assert_eq!(ids(&schedule.due(120_000)), ["b"]);
        schedule.reload(vec![spec("a", 60), spec("b", 60)], 130_000);
        assert_eq!(ids(&schedule.due(130_000)), ["a"]);
    }
}
