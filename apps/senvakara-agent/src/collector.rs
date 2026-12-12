//! The seam for collectors, and the scheduler that runs them.
//!
//! A collector reads one source (for example `/proc/stat` or the cgroups of
//! the running units) and returns samples under normalised series names.
//! The naming scheme is `senvakara_monitor_core::model`'s; the store treats
//! a name as an opaque key. The collectors of this agent are in
//! `crate::collect` (MON-IMPL-35). Samples and observations also go to the
//! rules' board (`crate::rules`, MON-IMPL-37).

use std::sync::{Arc, Mutex};

use senvakara_monitor_core::protocol::{from_fixed, series_unit};
use senvakara_monitor_core::rules::Value;

use crate::rules::Board;
use crate::store::{Store, Tick};

/// One value of one series at the time of the tick that collected it.
/// Values are integers: the measurement times the scale of its signal
/// (`protocol::series_unit`): ratios in hundredths, sizes in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    pub name: String,
    pub value: i64,
}

impl Sample {
    pub fn new(name: impl Into<String>, value: i64) -> Self {
        Self {
            name: name.into(),
            value,
        }
    }
}

/// Something a collector has to say once instead of as samples, such as a
/// host whose cgroup layout it cannot read. It becomes an event, recorded
/// once per store under `key` (`Store::append_event_once`).
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub key: String,
    pub kind: String,
    pub body: serde_json::Value,
}

/// A value for the rules that is not stored as a series, such as the
/// used share of a filesystem (MON-IMPL-37). Samples reach the rules too,
/// as their series' signal and subject.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub signal: String,
    pub subject: String,
    pub value: Value,
}

/// A source of samples.
pub trait Collector: Send {
    /// Short name for the log ("procfs", "cgroups").
    fn name(&self) -> &str;

    /// Seconds between two collections; rounded up to a multiple of the
    /// sample interval.
    fn interval_secs(&self) -> u32;

    /// The samples of this tick. `now` is the tick's Unix time, aligned to
    /// the sample interval. An error skips this collector for this tick.
    fn collect(&mut self, now: i64) -> Result<Vec<Sample>, String>;

    /// Notices raised since the last call; asked after each collection.
    fn notices(&mut self) -> Vec<Notice> {
        Vec::new()
    }

    /// Observations of the last collection that are not samples; asked
    /// after each collection.
    fn observations(&mut self) -> Vec<Observation> {
        Vec::new()
    }
}

/// Ticks buffered before they are written: one transaction per minute
/// instead of one per tick (MON-SPIKE-07, finding 4). A crash loses at most
/// that minute.
const FLUSH_SECS: i64 = 60;

/// Runs collectors on the sample grid, writes their samples and keeps the
/// store maintained.
pub struct Scheduler {
    collectors: Vec<(Box<dyn Collector>, i64)>,
    interval: i64,
    pending: Vec<Tick>,
    /// Notices waiting for the next flush, with their tick.
    notices: Vec<(i64, Notice)>,
    last_flush: Option<i64>,
    /// Where samples and observations go for the rules, if anywhere.
    board: Option<Arc<Board>>,
}

/// What one call of [`Scheduler::tick`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TickReport {
    pub samples: usize,
    /// `(collector, error)` for each collector that failed this tick.
    pub failures: Vec<(String, String)>,
    pub flushed: bool,
}

impl Scheduler {
    pub fn new(collectors: Vec<Box<dyn Collector>>, sample_interval_secs: u32) -> Self {
        let interval = i64::from(sample_interval_secs.max(1));
        let collectors = collectors
            .into_iter()
            .map(|collector| {
                let every = i64::from(collector.interval_secs()).max(interval);
                let every = (every + interval - 1) / interval * interval;
                (collector, every)
            })
            .collect();
        Self {
            collectors,
            interval,
            pending: Vec::new(),
            notices: Vec::new(),
            last_flush: None,
            board: None,
        }
    }

    /// Posts every sample and observation on `board` for the rules.
    pub fn with_board(mut self, board: Arc<Board>) -> Self {
        self.board = Some(board);
        self
    }

    /// The first tick time after `now`, on the sample grid.
    pub fn next_tick(&self, now: i64) -> i64 {
        now.div_euclid(self.interval) * self.interval + self.interval
    }

    /// Collects from every collector due at `now`, then writes and
    /// maintains the store once a minute.
    ///
    /// Fails only when the store fails; the buffered ticks are kept and
    /// written on the next flush.
    pub fn tick(&mut self, now: i64, store: &Mutex<Store>) -> Result<TickReport, String> {
        let ts = now.div_euclid(self.interval) * self.interval;
        let mut report = TickReport::default();
        let mut samples = Vec::new();
        for (collector, every) in &mut self.collectors {
            if ts.rem_euclid(*every) != 0 {
                continue;
            }
            match collector.collect(ts) {
                Ok(mut got) => samples.append(&mut got),
                Err(error) => report.failures.push((collector.name().to_string(), error)),
            }
            let notices = collector.notices();
            self.notices
                .extend(notices.into_iter().map(|notice| (ts, notice)));
            let observations = collector.observations();
            if let Some(board) = &self.board {
                let at = ts.saturating_mul(1000);
                for seen in observations {
                    board.post(&seen.signal, &seen.subject, at, seen.value);
                }
            }
        }
        if let Some(board) = &self.board {
            post_samples(board, &samples, ts.saturating_mul(1000));
        }
        report.samples = samples.len();
        if !samples.is_empty() {
            self.pending.push(Tick { ts, samples });
        }
        let due = self
            .last_flush
            .is_none_or(|last| ts.div_euclid(FLUSH_SECS) != last.div_euclid(FLUSH_SECS));
        if due {
            let mut store = store.lock().unwrap();
            store.insert(&self.pending).map_err(|e| e.to_string())?;
            self.pending.clear();
            for (at, notice) in self.notices.drain(..) {
                store
                    .append_event_once(&notice.key, at, &notice.kind, &notice.body)
                    .map_err(|e| e.to_string())?;
            }
            store.maintain(now).map_err(|e| e.to_string())?;
            self.last_flush = Some(ts);
            report.flushed = true;
        }
        Ok(report)
    }
}

/// Posts samples as their series' signal and subject, in the unit of the
/// signal (`cpu.percent` 12.5, not 1250).
fn post_samples(board: &Board, samples: &[Sample], at_ms: i64) {
    for sample in samples {
        let Some((subject, signal)) = sample.name.rsplit_once('/') else {
            continue;
        };
        let scale = series_unit(&sample.name).map_or(1, |unit| unit.scale);
        let value = Value::Number(from_fixed(sample.value, scale));
        board.post(signal, subject, at_ms, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::StoreOptions;

    struct Counting {
        every: u32,
        calls: Vec<i64>,
        fail: bool,
    }

    impl Collector for Counting {
        fn name(&self) -> &str {
            "counting"
        }

        fn interval_secs(&self) -> u32 {
            self.every
        }

        fn collect(&mut self, now: i64) -> Result<Vec<Sample>, String> {
            self.calls.push(now);
            if self.fail {
                return Err("source gone".into());
            }
            Ok(vec![Sample::new(format!("c{}", self.every), now)])
        }
    }

    fn store() -> Mutex<Store> {
        Mutex::new(Store::open_in_memory(StoreOptions::default()).unwrap())
    }

    #[test]
    fn collectors_run_on_their_interval_and_samples_are_written_each_minute() {
        let store = store();
        let collectors: Vec<Box<dyn Collector>> = vec![
            Box::new(Counting {
                every: 15,
                calls: Vec::new(),
                fail: false,
            }),
            // 20 s on a 15 s grid becomes every 30 s.
            Box::new(Counting {
                every: 20,
                calls: Vec::new(),
                fail: false,
            }),
        ];
        let mut scheduler = Scheduler::new(collectors, 15);
        let start = 1_800_000_000; // a whole minute
        let mut flushes = 0;
        let mut now = start;
        while now < start + 180 {
            let report = scheduler.tick(now + 3, &store).unwrap();
            flushes += usize::from(report.flushed);
            now = scheduler.next_tick(now + 3);
        }
        assert_eq!(flushes, 3);
        let list = store.lock().unwrap().series().unwrap();
        let names: Vec<_> = list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["c15", "c20"]);
        assert_eq!(list[0].first_seen, start);
        // The ticks of the last minute are still buffered.
        assert_eq!(list[0].last_seen, start + 120);
    }

    struct Telling;

    impl Collector for Telling {
        fn name(&self) -> &str {
            "telling"
        }

        fn interval_secs(&self) -> u32 {
            15
        }

        fn collect(&mut self, _now: i64) -> Result<Vec<Sample>, String> {
            Ok(Vec::new())
        }

        fn notices(&mut self) -> Vec<Notice> {
            vec![Notice {
                key: "layout".into(),
                kind: "collector.unsupported".into(),
                body: serde_json::json!({ "layout": "v1" }),
            }]
        }
    }

    #[test]
    fn a_notice_becomes_one_event_at_the_flush_however_often_it_is_raised() {
        let store = store();
        let mut scheduler = Scheduler::new(vec![Box::new(Telling)], 15);
        let start = 1_800_000_000;
        for i in 0..8 {
            scheduler.tick(start + 15 * i, &store).unwrap();
        }
        let page = store.lock().unwrap().events_since(0, 10).unwrap();
        assert_eq!(page.events.len(), 1);
        assert_eq!(page.events[0].kind, "collector.unsupported");
        assert_eq!(page.events[0].ts, start);
    }

    #[test]
    fn a_failing_collector_is_reported_and_the_tick_goes_on() {
        let store = store();
        let collectors: Vec<Box<dyn Collector>> = vec![Box::new(Counting {
            every: 15,
            calls: Vec::new(),
            fail: true,
        })];
        let mut scheduler = Scheduler::new(collectors, 15);
        let report = scheduler.tick(1_800_000_000, &store).unwrap();
        assert_eq!(
            report.failures,
            [("counting".to_string(), "source gone".to_string())]
        );
        assert!(report.flushed);
    }
}
