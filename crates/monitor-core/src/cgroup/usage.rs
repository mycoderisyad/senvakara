//! The resource use of one cgroup at one moment, and rates between two.

use serde::{Deserialize, Serialize};

use super::files::{
    parse_cpu_stat, parse_io_stat, parse_memory_events, parse_memory_max, parse_memory_stat,
    parse_single, CpuStat, IoStat, MemoryEvents, MemoryMax, MemoryStat,
};
use crate::procfs::{parse_pressure, per_sec, Pressure, PressureLine};

/// The files of a cgroup directory that [`Usage::from_files`] reads.
pub const FILES: [&str; 10] = [
    "cpu.stat",
    "memory.current",
    "memory.max",
    "memory.stat",
    "memory.events",
    "io.stat",
    "pids.current",
    "cpu.pressure",
    "memory.pressure",
    "io.pressure",
];

/// One cgroup's files, parsed. A file that was missing or unreadable is
/// `None` (or empty for `io`), never zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub cpu: Option<CpuStat>,
    pub memory_current: Option<u64>,
    pub memory_max: Option<MemoryMax>,
    pub memory_stat: Option<MemoryStat>,
    pub memory_events: Option<MemoryEvents>,
    pub io: Vec<IoStat>,
    pub pids: Option<u64>,
    pub cpu_pressure: Option<Pressure>,
    pub memory_pressure: Option<Pressure>,
    pub io_pressure: Option<Pressure>,
}

impl Usage {
    /// Parses the files given as `(file name, text)`, such as
    /// `("cpu.stat", "...")`. Names not in [`FILES`] are ignored.
    pub fn from_files<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut usage = Self::default();
        for (name, text) in files {
            let pressure = || Some(parse_pressure(text)).filter(|p| p.some.is_some());
            match name {
                "cpu.stat" => usage.cpu = parse_cpu_stat(text),
                "memory.current" => usage.memory_current = parse_single(text),
                "memory.max" => usage.memory_max = parse_memory_max(text),
                "memory.stat" => usage.memory_stat = parse_memory_stat(text),
                "memory.events" => usage.memory_events = parse_memory_events(text),
                "io.stat" => usage.io = parse_io_stat(text),
                "pids.current" => usage.pids = parse_single(text),
                "cpu.pressure" => usage.cpu_pressure = pressure(),
                "memory.pressure" => usage.memory_pressure = pressure(),
                "io.pressure" => usage.io_pressure = pressure(),
                _ => {}
            }
        }
        usage
    }

    /// Memory in use without the page cache the kernel can drop first:
    /// `memory.current` minus `inactive_file`. This is the figure
    /// `docker stats` shows on cgroup v2 hosts.
    pub fn memory_without_cache(&self) -> Option<u64> {
        let stat = self.memory_stat?;
        Some(self.memory_current?.saturating_sub(stat.inactive_file))
    }

    /// Bytes read over every device.
    pub fn read_bytes(&self) -> u64 {
        self.io
            .iter()
            .fold(0, |sum, io| sum.saturating_add(io.rbytes))
    }

    /// Bytes written over every device.
    pub fn written_bytes(&self) -> u64 {
        self.io
            .iter()
            .fold(0, |sum, io| sum.saturating_add(io.wbytes))
    }
}

/// Rates of one cgroup between two readings. `None` where a file was
/// missing in either reading or a counter went down: the cgroup was
/// removed and made again (a restarted container) in between.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageRates {
    /// CPU time per wall time; 100 is one full core, so it can pass 100.
    pub cpu_percent: Option<f64>,
    pub read_bytes_per_sec: Option<f64>,
    pub write_bytes_per_sec: Option<f64>,
    /// Share of the interval some task of the cgroup stalled, 0 to 100.
    pub cpu_pressure_percent: Option<f64>,
    pub memory_pressure_percent: Option<f64>,
    pub io_pressure_percent: Option<f64>,
}

fn stall(prev: Option<Pressure>, now: Option<Pressure>, secs: f64) -> Option<f64> {
    PressureLine::stall_percent(&prev?.some?, &now?.some?, secs)
}

/// Rates between two readings `secs` seconds apart.
pub fn usage_rates(prev: &Usage, now: &Usage, secs: f64) -> UsageRates {
    let cpu = match (prev.cpu, now.cpu) {
        (Some(a), Some(b)) => per_sec(a.usage_usec, b.usage_usec, secs),
        _ => None,
    };
    // No io.stat lines means no I/O yet, which is a valid zero; only a
    // drop in the total is a reset.
    let io = |a: u64, b: u64| per_sec(a, b, secs);
    UsageRates {
        cpu_percent: cpu.map(|usec_per_sec| usec_per_sec / 10_000.0),
        read_bytes_per_sec: io(prev.read_bytes(), now.read_bytes()),
        write_bytes_per_sec: io(prev.written_bytes(), now.written_bytes()),
        cpu_pressure_percent: stall(prev.cpu_pressure, now.cpu_pressure, secs),
        memory_pressure_percent: stall(prev.memory_pressure, now.memory_pressure, secs),
        io_pressure_percent: stall(prev.io_pressure, now.io_pressure, secs),
    }
}
