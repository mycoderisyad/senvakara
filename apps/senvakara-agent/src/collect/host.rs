//! Host-wide series: CPU, memory, swap, load, uptime, disks, interfaces,
//! pressure and filesystem space.

use senvakara_monitor_core::model::{Signal, Subject};
use senvakara_monitor_core::procfs::{
    derive, disk_rates, parse_diskstats, parse_loadavg, parse_meminfo, parse_net_dev,
    parse_pressure, parse_stat, parse_uptime, per_sec, restarted, DiskStat, NetDev, Pressure,
    PressureLine, Snapshot,
};
use senvakara_monitor_core::protocol::{signal_scale, to_fixed};
use senvakara_monitor_core::rules::Value;

use super::space::filesystems;
use super::{push_all, sample, Files, PROC_FILE_CAP};
use crate::collector::{Collector, Observation, Sample};
use crate::rules::{DISK_USED_PERCENT, MEMORY_PRESSURE};

/// The three pressure files, in the order of [`PRESSURE_SIGNALS`].
const PRESSURE_FILES: [&str; 3] = [
    "/proc/pressure/cpu",
    "/proc/pressure/memory",
    "/proc/pressure/io",
];

const PRESSURE_SIGNALS: [Signal; 3] = [
    Signal::CpuPressure,
    Signal::MemoryPressure,
    Signal::IoPressure,
];

/// The readings of one tick that the next tick's rates need.
#[derive(Debug, Clone)]
struct Reading {
    ts: i64,
    snapshot: Snapshot,
    disks: Vec<DiskStat>,
    interfaces: Vec<NetDev>,
    pressure: [Option<Pressure>; 3],
}

/// What one tick read, before the series are made.
pub(super) struct Tick {
    reading: Reading,
    has_load: bool,
}

/// Reads the whole host every tick. Memory: the previous tick's readings,
/// a few KiB plus one entry per disk and interface.
pub struct HostCollector<F: Files> {
    files: F,
    interval_secs: u32,
    previous: Option<Reading>,
    /// Observations of the last collection for the rules: memory pressure
    /// (`some avg60`) and the used share of each filesystem.
    observed: Vec<Observation>,
}

impl<F: Files> HostCollector<F> {
    pub fn new(files: F, interval_secs: u32) -> Self {
        Self {
            files,
            interval_secs,
            previous: None,
            observed: Vec::new(),
        }
    }

    fn proc(&self, path: &str) -> Option<String> {
        self.files.read(path, PROC_FILE_CAP).ok()
    }

    /// Reads every source of the host at `ts`. Fails only when
    /// `/proc/stat` cannot be read: without it nothing else is trusted to
    /// come from a Linux `/proc`.
    pub(super) fn read(&self, ts: i64) -> Result<Tick, String> {
        let stat = self
            .files
            .read("/proc/stat", PROC_FILE_CAP)
            .map_err(|error| format!("cannot read /proc/stat: {error}"))?;
        let stat = parse_stat(&stat);
        let memory = parse_meminfo(&self.proc("/proc/meminfo").unwrap_or_default());
        let uptime = self.proc("/proc/uptime").and_then(|t| parse_uptime(&t));
        let load = self.proc("/proc/loadavg").and_then(|t| parse_loadavg(&t));
        let interfaces = parse_net_dev(&self.proc("/proc/net/dev").unwrap_or_default());
        let disks = parse_diskstats(&self.proc("/proc/diskstats").unwrap_or_default());
        let pressure = PRESSURE_FILES.map(|path| {
            self.proc(path)
                .map(|text| parse_pressure(&text))
                .filter(|p| p.some.is_some())
        });
        let root = self.files.space("/").ok();
        let (net_rx, net_tx) = interfaces.iter().filter(|dev| dev.interface != "lo").fold(
            (0u64, 0u64),
            |(rx, tx), dev| {
                (
                    rx.saturating_add(dev.rx_bytes),
                    tx.saturating_add(dev.tx_bytes),
                )
            },
        );
        let snapshot = Snapshot {
            cpu_total: stat.cpu.map_or(0, |cpu| cpu.total()),
            cpu_idle: stat.cpu.map_or(0, |cpu| cpu.idle_all()),
            cpu_count: stat.cpus.len() as u32,
            mem_total: memory.total,
            mem_available: memory.available,
            swap_total: memory.swap_total,
            swap_free: memory.swap_free,
            uptime_secs: uptime.map_or(0.0, |up| up.up_secs),
            load1: load.map_or(0.0, |load| load.one),
            net_rx,
            net_tx,
            disk_total: root.map_or(0, |space| space.total),
            disk_used: root.map_or(0, |space| space.used()),
        };
        Ok(Tick {
            reading: Reading {
                ts,
                snapshot,
                disks,
                interfaces,
                pressure,
            },
            has_load: load.is_some(),
        })
    }

    /// The series of `tick`, with rates against the previous tick.
    pub(super) fn samples(&self, tick: &Tick) -> Vec<Sample> {
        let now = &tick.reading;
        // A host that restarted between the ticks has counters from zero:
        // no rate is honest then (ADR-049).
        let previous = self
            .previous
            .as_ref()
            .filter(|before| before.ts < now.ts)
            .filter(|before| !restarted(before.snapshot.uptime_secs, now.snapshot.uptime_secs));
        let secs = previous.map(|before| (now.ts - before.ts) as f64);
        let metrics = derive(
            &now.snapshot,
            previous
                .zip(secs)
                .map(|(before, secs)| (&before.snapshot, secs)),
            tick.has_load,
        );
        let mut out: Vec<Sample> = metrics
            .samples(now.ts.saturating_mul(1000))
            .into_iter()
            .filter_map(|s| {
                let fixed = to_fixed(s.value, signal_scale(s.key.signal))?;
                Some(Sample::new(s.key.name(), fixed))
            })
            .collect();
        if let (Some(before), Some(secs)) = (previous, secs) {
            rates(&mut out, before, now, secs);
        }
        out
    }

    /// Space of every block-device filesystem, as `disk:<device>` series.
    pub(super) fn space_samples(&self) -> Vec<(Subject, u64, u64)> {
        let mounts = self.proc("/proc/self/mounts").unwrap_or_default();
        filesystems(&mounts)
            .into_iter()
            .filter_map(|fs| {
                let space = self.files.space(&fs.mount).ok()?;
                (space.total > 0).then(|| (fs.subject, space.used(), space.total))
            })
            .collect()
    }
}

/// Disk, interface and pressure rates between two readings.
fn rates(out: &mut Vec<Sample>, before: &Reading, now: &Reading, secs: f64) {
    for disk in disk_rates(&before.disks, &now.disks, secs) {
        if let Some(subject) = Subject::disk(&disk.name) {
            push_all(
                out,
                &subject,
                &[
                    (Signal::DiskReadPerSec, disk.read_bytes_per_sec),
                    (Signal::DiskWritePerSec, disk.write_bytes_per_sec),
                    (Signal::DiskBusyPercent, disk.busy_percent),
                ],
            );
        }
    }
    for dev in &now.interfaces {
        let Some(subject) = Subject::interface(&dev.interface) else {
            continue;
        };
        let Some(old) = before
            .interfaces
            .iter()
            .find(|d| d.interface == dev.interface)
        else {
            continue;
        };
        push_all(
            out,
            &subject,
            &[
                (
                    Signal::NetRxPerSec,
                    per_sec(old.rx_bytes, dev.rx_bytes, secs),
                ),
                (
                    Signal::NetTxPerSec,
                    per_sec(old.tx_bytes, dev.tx_bytes, secs),
                ),
            ],
        );
    }
    for ((signal, old), new) in PRESSURE_SIGNALS
        .iter()
        .zip(&before.pressure)
        .zip(&now.pressure)
    {
        let stalled = match (old.and_then(|p| p.some), new.and_then(|p| p.some)) {
            (Some(a), Some(b)) => PressureLine::stall_percent(&a, &b, secs),
            _ => None,
        };
        push_all(out, &Subject::Host, &[(*signal, stalled)]);
    }
}

impl<F: Files> Collector for HostCollector<F> {
    fn name(&self) -> &str {
        "host"
    }

    fn interval_secs(&self) -> u32 {
        self.interval_secs
    }

    fn collect(&mut self, now: i64) -> Result<Vec<Sample>, String> {
        let tick = self.read(now)?;
        let mut out = self.samples(&tick);
        self.observed.clear();
        let memory = tick.reading.pressure[1].and_then(|p| p.some);
        if let Some(line) = memory {
            self.observed
                .push(observation(MEMORY_PRESSURE, &Subject::Host, line.avg60));
        }
        for (subject, used, total) in self.space_samples() {
            out.extend(sample(&subject, Signal::DiskUsed, used as f64));
            out.extend(sample(&subject, Signal::DiskTotal, total as f64));
            let percent = used as f64 * 100.0 / total as f64;
            self.observed
                .push(observation(DISK_USED_PERCENT, &subject, percent));
        }
        self.previous = Some(tick.reading);
        Ok(out)
    }

    fn observations(&mut self) -> Vec<Observation> {
        std::mem::take(&mut self.observed)
    }
}

fn observation(signal: &str, subject: &Subject, value: f64) -> Observation {
    Observation {
        signal: signal.to_string(),
        subject: subject.name(),
        value: Value::Number(value),
    }
}
