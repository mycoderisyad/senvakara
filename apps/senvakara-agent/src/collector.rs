//! The seam for collectors, and the scheduler that runs them.
//!
//! A collector reads one source (for example `/proc/stat` or the cgroups of
//! the running units) and returns samples under normalised series names.
//! The naming scheme is `senvakara_monitor_core::model`'s; the store treats
//! a name as an opaque key. No collector exists yet: they arrive with the
//! next tasks of phase 5, and until then `run` stores nothing but keeps the
//! store maintained.

use std::sync::Mutex;

use crate::store::{Store, Tick};

/// One value of one series at the time of the tick that collected it.
/// Values are integers: counters as deltas, ratios in hundredths, sizes in
/// bytes, as MON-SPIKE-07 stored them.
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
    last_flush: Option<i64>,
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
            last_flush: None,
        }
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
            store.maintain(now).map_err(|e| e.to_string())?;
            self.last_flush = Some(ts);
            report.flushed = true;
        }
        Ok(report)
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
