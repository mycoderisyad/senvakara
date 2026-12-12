//! The live window: what the section remembers of the live values while it is open.
//!
//! One ring per component (and one per app for its totals) holds the samples of the last
//! [`LIVE_WINDOW_MS`], 60 minutes, and never more than [`MAX_SAMPLES`] of them: 60 minutes at
//! the scheduler's shortest interval of 2 seconds (720 samples at its usual 5 seconds). The
//! oldest sample goes first. Nothing is written to disk, and everything is dropped when the
//! section closes, as the backend drops its own newest values then. Older history needs the
//! agent.

use std::collections::{HashMap, VecDeque};

use senvakara_app::monitoring::{ComponentUse, UseState};

use super::chart::Series;

/// How far back the live window reaches.
pub(super) const LIVE_WINDOW_MS: i64 = 3_600_000;
/// The most samples one ring holds.
pub(super) const MAX_SAMPLES: usize = 1_800;

/// One value of a sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Signal {
    /// Percent of one core.
    Cpu,
    /// Bytes.
    Memory,
    Pids,
    /// Bytes per second.
    DiskRead,
    DiskWrite,
}

const SIGNALS: usize = 5;

impl Signal {
    fn index(self) -> usize {
        match self {
            Signal::Cpu => 0,
            Signal::Memory => 1,
            Signal::Pids => 2,
            Signal::DiskRead => 3,
            Signal::DiskWrite => 4,
        }
    }
}

/// The values of one read at one moment. A value the read did not give is NaN, which a chart
/// draws as a gap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sample {
    pub(super) at_ms: i64,
    values: [f64; SIGNALS],
}

impl Sample {
    /// The sample of one component's read. A component that was not measured (gone, not
    /// supported, no access) leaves every value missing.
    pub(super) fn of(at_ms: i64, latest: &ComponentUse) -> Sample {
        let measured = latest.state == UseState::Measured;
        let value = |value: Option<f64>| value.filter(|_| measured).unwrap_or(f64::NAN);
        Sample {
            at_ms,
            values: [
                value(latest.cpu_percent),
                value(latest.memory_bytes.map(|bytes| bytes as f64)),
                value(latest.pids.map(|pids| pids as f64)),
                value(latest.read_bytes_per_sec),
                value(latest.write_bytes_per_sec),
            ],
        }
    }

    /// The totals of an app at `at_ms`: each value summed over the components that gave it,
    /// missing when none did.
    pub(super) fn total<'a>(
        at_ms: i64,
        latest: impl IntoIterator<Item = &'a ComponentUse>,
    ) -> Sample {
        let mut values = [f64::NAN; SIGNALS];
        for one in latest {
            for (sum, value) in values.iter_mut().zip(Sample::of(at_ms, one).values) {
                if !value.is_nan() {
                    *sum = if sum.is_nan() { value } else { *sum + value };
                }
            }
        }
        Sample { at_ms, values }
    }

    /// The value of `signal`, or `None` when the read did not give it.
    #[cfg(test)]
    pub(super) fn value(&self, signal: Signal) -> Option<f64> {
        Some(self.values[signal.index()]).filter(|value| !value.is_nan())
    }
}

/// The rings of the section, by key: a component id, or [`app_key`] for an app's totals.
#[derive(Default)]
pub(super) struct Rings {
    by_key: HashMap<String, VecDeque<Sample>>,
}

/// The key of the ring that holds the totals of app `id`.
pub(super) fn app_key(id: &str) -> String {
    format!("app:{id}")
}

impl Rings {
    /// Add a sample to the ring of `key`. Samples older than the live window before it, and
    /// the oldest ones beyond [`MAX_SAMPLES`], are dropped. A sample that is not newer than
    /// the ring's last (the clock was set back) is not kept: a series is sorted by time.
    pub(super) fn push(&mut self, key: &str, sample: Sample) {
        let ring = self.by_key.entry(key.to_string()).or_default();
        if ring.back().is_some_and(|last| last.at_ms >= sample.at_ms) {
            return;
        }
        ring.push_back(sample);
        let floor = sample.at_ms - LIVE_WINDOW_MS;
        while ring
            .front()
            .is_some_and(|first| first.at_ms < floor || ring.len() > MAX_SAMPLES)
        {
            ring.pop_front();
        }
    }

    /// The samples of `key` as one line of a chart, missing values included as gaps.
    pub(super) fn series(&self, key: &str, signal: Signal, label: &str, colour: usize) -> Series {
        let points = self
            .by_key
            .get(key)
            .map(|ring| {
                ring.iter()
                    .map(|sample| (sample.at_ms, sample.values[signal.index()]))
                    .collect()
            })
            .unwrap_or_default();
        Series {
            label: label.to_string(),
            colour,
            interval_ms: 0,
            points,
        }
    }

    /// The newest sample of `key`.
    #[cfg(test)]
    pub(super) fn newest(&self, key: &str) -> Option<&Sample> {
        self.by_key.get(key).and_then(VecDeque::back)
    }

    /// The moment of the oldest sample among `keys`: how far back their charts can go.
    pub(super) fn oldest_ms<'a>(&self, keys: impl IntoIterator<Item = &'a str>) -> Option<i64> {
        keys.into_iter()
            .filter_map(|key| self.by_key.get(key)?.front())
            .map(|sample| sample.at_ms)
            .min()
    }

    /// Drop the rings whose key `keep` does not want (a component or an app that was removed).
    pub(super) fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.by_key.retain(|key, _| keep(key));
    }

    /// Forget everything: the section closed.
    pub(super) fn clear(&mut self) {
        self.by_key.clear();
    }

    #[cfg(test)]
    fn len(&self, key: &str) -> usize {
        self.by_key.get(key).map_or(0, VecDeque::len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latest(cpu: Option<f64>, memory: Option<u64>) -> ComponentUse {
        ComponentUse {
            component_id: "c1".into(),
            host_id: "h1".into(),
            state: UseState::Measured,
            reason: None,
            cpu_percent: cpu,
            memory_bytes: memory,
            memory_limit: None,
            pids: Some(4),
            read_bytes_per_sec: Some(1024.0),
            write_bytes_per_sec: None,
            approximate: false,
        }
    }

    fn sample(at_ms: i64, cpu: f64) -> Sample {
        Sample::of(at_ms, &latest(Some(cpu), Some(1_000)))
    }

    #[test]
    fn a_ring_never_holds_more_than_its_cap_and_drops_the_oldest() {
        let mut rings = Rings::default();
        for index in 0..(MAX_SAMPLES as i64 + 50) {
            rings.push("c1", sample(index, index as f64));
        }
        assert_eq!(rings.len("c1"), MAX_SAMPLES);
        assert_eq!(rings.oldest_ms(["c1"]), Some(50));
        assert_eq!(
            rings.newest("c1").and_then(|s| s.value(Signal::Cpu)),
            Some(MAX_SAMPLES as f64 + 49.0)
        );
    }

    #[test]
    fn samples_older_than_sixty_minutes_leave_the_ring() {
        let mut rings = Rings::default();
        rings.push("c1", sample(0, 1.0));
        rings.push("c1", sample(5_000, 2.0));
        rings.push("c1", sample(LIVE_WINDOW_MS + 4_000, 3.0));
        assert_eq!(rings.len("c1"), 2);
        assert_eq!(rings.oldest_ms(["c1"]), Some(5_000));
    }

    #[test]
    fn closing_the_section_forgets_every_ring() {
        let mut rings = Rings::default();
        rings.push("c1", sample(1, 1.0));
        rings.push(&app_key("a1"), sample(1, 1.0));
        rings.clear();
        assert_eq!(rings.len("c1"), 0);
        assert_eq!(rings.oldest_ms(["c1", "app:a1"]), None);
        assert!(rings.series("c1", Signal::Cpu, "web", 0).points.is_empty());
    }

    #[test]
    fn each_signal_becomes_its_own_series_sorted_by_time() {
        let mut rings = Rings::default();
        rings.push("c1", Sample::of(1_000, &latest(None, Some(100))));
        rings.push("c1", Sample::of(6_000, &latest(Some(12.5), Some(200))));
        let cpu = rings.series("c1", Signal::Cpu, "web", 3);
        assert_eq!((cpu.label.as_str(), cpu.colour), ("web", 3));
        // The first read has no CPU yet: a gap, not a zero.
        assert!(cpu.points[0].1.is_nan());
        assert_eq!(cpu.points[1], (6_000, 12.5));
        let memory = rings.series("c1", Signal::Memory, "web", 0);
        assert_eq!(memory.points, [(1_000, 100.0), (6_000, 200.0)]);
        let read = rings.series("c1", Signal::DiskRead, "Read", 0);
        assert_eq!(read.points[1], (6_000, 1024.0));
        let write = rings.series("c1", Signal::DiskWrite, "Write", 1);
        assert!(write.points.iter().all(|(_, value)| value.is_nan()));
        assert_eq!(rings.series("c1", Signal::Pids, "web", 0).points[0].1, 4.0);
    }

    #[test]
    fn a_sample_from_before_the_last_one_is_not_kept() {
        let mut rings = Rings::default();
        rings.push("c1", sample(10_000, 1.0));
        rings.push("c1", sample(9_000, 2.0));
        rings.push("c1", sample(10_000, 3.0));
        assert_eq!(rings.len("c1"), 1);
    }

    #[test]
    fn a_component_that_is_gone_leaves_a_gap_and_not_its_last_value() {
        let gone = ComponentUse {
            state: UseState::Gone,
            ..latest(Some(50.0), Some(10))
        };
        let sample = Sample::of(1, &gone);
        assert_eq!(sample.value(Signal::Cpu), None);
        assert_eq!(sample.value(Signal::Memory), None);
    }

    #[test]
    fn totals_add_what_was_measured_and_stay_missing_when_nothing_was() {
        let a = latest(Some(10.0), Some(100));
        let b = latest(None, Some(50));
        let total = Sample::total(7, [&a, &b]);
        assert_eq!(total.value(Signal::Cpu), Some(10.0));
        assert_eq!(total.value(Signal::Memory), Some(150.0));
        assert_eq!(total.value(Signal::Pids), Some(8.0));
        assert_eq!(total.value(Signal::DiskWrite), None);
        let nothing = Sample::total(7, []);
        assert_eq!(nothing.value(Signal::Cpu), None);
    }

    #[test]
    fn removed_components_lose_their_ring() {
        let mut rings = Rings::default();
        rings.push("c1", sample(1, 1.0));
        rings.push("c2", sample(1, 1.0));
        rings.retain(|key| key == "c2");
        assert_eq!((rings.len("c1"), rings.len("c2")), (0, 1));
    }
}
