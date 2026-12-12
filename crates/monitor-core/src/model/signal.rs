//! What is measured, with a stable name and a unit.

use serde::{Deserialize, Serialize};
use std::fmt;

use super::UnknownName;

/// The unit of a signal's values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    /// 0 to 100; CPU of a cgroup can exceed 100 (one core is 100).
    Percent,
    Bytes,
    BytesPerSec,
    /// A plain number of things (processes, CPUs, events).
    Count,
    Seconds,
    /// A load average: runnable tasks, not a percentage.
    Load,
}

/// One measured quantity. A host, a disk, an interface, a unit or a
/// container each has some of them; see [`super::SeriesKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Signal {
    /// Busy share of all CPUs for a host; of one core for a cgroup.
    CpuPercent,
    CpuCount,
    /// Host: total minus available. Cgroup: `memory.current`.
    MemoryUsed,
    /// Cgroup: `memory.current` minus `inactive_file` (no reclaimable
    /// page cache).
    MemoryWithoutCache,
    /// Host: `MemTotal`. Cgroup: `memory.max` when it is not `max`.
    MemoryLimit,
    SwapUsed,
    SwapTotal,
    DiskUsed,
    DiskTotal,
    DiskReadPerSec,
    DiskWritePerSec,
    /// Share of the time the device had I/O in flight.
    DiskBusyPercent,
    NetRxPerSec,
    NetTxPerSec,
    Load1,
    Uptime,
    /// Processes and threads of a cgroup (`pids.current`).
    Pids,
    /// Times the cgroup hit `memory.max` (`memory.events` `max`).
    MemoryMaxEvents,
    /// OOM kills inside the cgroup (`memory.events` `oom_kill`).
    OomKills,
    /// Share of time some task stalled on CPU, over the last 10 s.
    CpuPressure,
    MemoryPressure,
    IoPressure,
}

/// Every signal with its stored name and unit. The names are a stored
/// format: never rename one, add a new one instead.
const SIGNALS: [(Signal, &str, Unit); 22] = [
    (Signal::CpuPercent, "cpu.percent", Unit::Percent),
    (Signal::CpuCount, "cpu.count", Unit::Count),
    (Signal::MemoryUsed, "memory.used", Unit::Bytes),
    (Signal::MemoryWithoutCache, "memory.no_cache", Unit::Bytes),
    (Signal::MemoryLimit, "memory.limit", Unit::Bytes),
    (Signal::SwapUsed, "swap.used", Unit::Bytes),
    (Signal::SwapTotal, "swap.total", Unit::Bytes),
    (Signal::DiskUsed, "disk.used", Unit::Bytes),
    (Signal::DiskTotal, "disk.total", Unit::Bytes),
    (Signal::DiskReadPerSec, "disk.read_rate", Unit::BytesPerSec),
    (
        Signal::DiskWritePerSec,
        "disk.write_rate",
        Unit::BytesPerSec,
    ),
    (Signal::DiskBusyPercent, "disk.busy", Unit::Percent),
    (Signal::NetRxPerSec, "net.rx_rate", Unit::BytesPerSec),
    (Signal::NetTxPerSec, "net.tx_rate", Unit::BytesPerSec),
    (Signal::Load1, "load.1m", Unit::Load),
    (Signal::Uptime, "uptime", Unit::Seconds),
    (Signal::Pids, "pids", Unit::Count),
    (Signal::MemoryMaxEvents, "memory.max_events", Unit::Count),
    (Signal::OomKills, "memory.oom_kills", Unit::Count),
    (Signal::CpuPressure, "pressure.cpu", Unit::Percent),
    (Signal::MemoryPressure, "pressure.memory", Unit::Percent),
    (Signal::IoPressure, "pressure.io", Unit::Percent),
];

impl Signal {
    /// Every signal.
    pub fn all() -> impl Iterator<Item = Signal> {
        SIGNALS.iter().map(|(signal, _, _)| *signal)
    }

    /// The stored name, such as `cpu.percent`.
    pub fn as_str(self) -> &'static str {
        SIGNALS
            .iter()
            .find(|(signal, _, _)| *signal == self)
            .map_or("", |(_, name, _)| name)
    }

    /// The signal with that stored name, or `None`.
    pub fn parse(name: &str) -> Option<Self> {
        SIGNALS
            .iter()
            .find(|(_, known, _)| *known == name)
            .map(|(signal, _, _)| *signal)
    }

    pub fn unit(self) -> Unit {
        SIGNALS
            .iter()
            .find(|(signal, _, _)| *signal == self)
            .map_or(Unit::Count, |(_, _, unit)| *unit)
    }
}

impl fmt::Display for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<Signal> for String {
    fn from(signal: Signal) -> Self {
        signal.as_str().to_string()
    }
}

impl TryFrom<String> for Signal {
    type Error = UnknownName;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::parse(&name).ok_or_else(|| UnknownName::of(&name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_signal_has_a_distinct_name_that_round_trips() {
        let names: std::collections::HashSet<&str> = Signal::all().map(Signal::as_str).collect();
        assert_eq!(names.len(), SIGNALS.len());
        for signal in Signal::all() {
            assert!(!signal.as_str().is_empty());
            assert!(!signal.as_str().contains('/'), "'/' separates a key");
            assert_eq!(Signal::parse(signal.as_str()), Some(signal));
        }
        assert_eq!(Signal::NetRxPerSec.unit(), Unit::BytesPerSec);
    }
}
