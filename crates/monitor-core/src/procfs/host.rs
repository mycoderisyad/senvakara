//! The host card's metrics (MON-01, MON-IMPL-01), read agentless.
//!
//! Linux values come from one read-only command over SSH (`/proc` + `df`),
//! so no agent and no root are needed. Rates (CPU %, network bytes/s) come
//! from two snapshots. Moved from `senvakara-metrics` (ADR-049): the same
//! command, fields and values, now parsed by the per-file parsers of
//! [`crate::procfs`].

use serde::{Deserialize, Serialize};

use super::{busy_percent, df, loadavg, meminfo, netdev, per_sec, restarted, stat, uptime};
use crate::model::{Sample, SeriesKey, Signal};

#[cfg(test)]
mod tests;

/// The Linux snapshot command. Fixed text, no interpolation.
pub const LINUX_COMMAND: &str =
    "cat /proc/stat /proc/meminfo /proc/uptime /proc/loadavg /proc/net/dev; \
echo '@@DF'; df -P -B1 /; echo '@@NPROC'; nproc";

/// The counters of one run of [`LINUX_COMMAND`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Sum of all jiffies on the aggregate `cpu` line.
    pub cpu_total: u64,
    /// idle + iowait jiffies.
    pub cpu_idle: u64,
    pub cpu_count: u32,
    pub mem_total: u64,
    pub mem_available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    pub uptime_secs: f64,
    pub load1: f64,
    /// Bytes over all non-loopback interfaces.
    pub net_rx: u64,
    pub net_tx: u64,
    pub disk_total: u64,
    pub disk_used: u64,
}

/// What the UI shows for one host at one moment.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    /// `None` on the first sample (no previous snapshot to diff against).
    pub cpu_percent: Option<f64>,
    pub cpu_count: u32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub disk_used: u64,
    pub disk_total: u64,
    pub net_rx_per_sec: Option<f64>,
    pub net_tx_per_sec: Option<f64>,
    pub uptime_secs: f64,
    pub load1: Option<f64>,
}

/// The `/proc/meminfo` keys the snapshot keeps.
const MEMINFO_KEYS: [&str; 4] = ["MemTotal", "MemAvailable", "SwapTotal", "SwapFree"];

#[derive(Clone, Copy)]
enum Section {
    Proc,
    Df,
    Nproc,
}

/// Parses the output of [`LINUX_COMMAND`]. Never fails: what is missing or
/// unreadable stays 0.
pub fn parse_linux(text: &str) -> Snapshot {
    let mut s = Snapshot::default();
    let mut section = Section::Proc;
    for line in text.lines() {
        match line.trim() {
            "@@DF" => {
                section = Section::Df;
                continue;
            }
            "@@NPROC" => {
                section = Section::Nproc;
                continue;
            }
            _ => {}
        }
        match section {
            Section::Df => {
                if let Some(root) = df::line(line).filter(|entry| entry.mount == "/") {
                    s.disk_total = root.total;
                    s.disk_used = root.used;
                }
            }
            Section::Nproc => s.cpu_count = line.trim().parse().unwrap_or(s.cpu_count),
            Section::Proc => proc_line(&mut s, line),
        }
    }
    s
}

/// One line of the concatenated `/proc` files, recognised by its shape
/// because `cat` prints them without separators.
fn proc_line(s: &mut Snapshot, line: &str) {
    if let Some(cpu) = stat::cpu_line(line) {
        s.cpu_total = cpu.total();
        s.cpu_idle = cpu.idle_all();
    } else if let Some((key, bytes)) =
        meminfo::line(line).filter(|(key, _)| MEMINFO_KEYS.contains(key))
    {
        match key {
            "MemTotal" => s.mem_total = bytes,
            "MemAvailable" => s.mem_available = bytes,
            "SwapTotal" => s.swap_total = bytes,
            _ => s.swap_free = bytes,
        }
    } else if let Some(dev) = netdev::line(line) {
        if dev.interface != "lo" {
            s.net_rx = s.net_rx.saturating_add(dev.rx_bytes);
            s.net_tx = s.net_tx.saturating_add(dev.tx_bytes);
        }
    } else {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // /proc/uptime: "16158.24 31731.18"; /proc/loadavg: "1.03 0.49 0.18
        // 2/767 8500". The first two-number line is the uptime.
        if fields.len() == 2 && s.uptime_secs == 0.0 {
            if let Some(up) = uptime::line(line) {
                s.uptime_secs = up.up_secs;
            }
        } else if loadavg::looks_like(&fields) {
            s.load1 = fields[0].parse().unwrap_or(0.0);
        }
    }
}

/// Derives display metrics; `prev` with its age in seconds enables rates.
/// A host that restarted in between (smaller uptime) gets no rates.
pub fn derive(now: &Snapshot, prev: Option<(&Snapshot, f64)>, has_load: bool) -> Metrics {
    let mut m = Metrics {
        cpu_count: now.cpu_count,
        mem_used: now.mem_total.saturating_sub(now.mem_available),
        mem_total: now.mem_total,
        swap_used: now.swap_total.saturating_sub(now.swap_free),
        swap_total: now.swap_total,
        disk_used: now.disk_used,
        disk_total: now.disk_total,
        uptime_secs: now.uptime_secs,
        load1: has_load.then_some(now.load1),
        ..Default::default()
    };
    let Some((p, secs)) = prev else {
        return m;
    };
    if restarted(p.uptime_secs, now.uptime_secs) {
        return m;
    }
    m.cpu_percent = busy_percent(p.cpu_total, p.cpu_idle, now.cpu_total, now.cpu_idle);
    let rx = per_sec(p.net_rx, now.net_rx, secs);
    let tx = per_sec(p.net_tx, now.net_tx, secs);
    if let (Some(rx), Some(tx)) = (rx, tx) {
        m.net_rx_per_sec = Some(rx);
        m.net_tx_per_sec = Some(tx);
    }
    m
}

impl Metrics {
    /// The values as host series at `at_ms` (Unix milliseconds). A value
    /// that is not known yet (`None`) gives no sample.
    pub fn samples(&self, at_ms: i64) -> Vec<Sample> {
        let values = [
            (Signal::CpuPercent, self.cpu_percent),
            (Signal::CpuCount, Some(f64::from(self.cpu_count))),
            (Signal::MemoryUsed, Some(self.mem_used as f64)),
            (Signal::MemoryLimit, Some(self.mem_total as f64)),
            (Signal::SwapUsed, Some(self.swap_used as f64)),
            (Signal::SwapTotal, Some(self.swap_total as f64)),
            (Signal::DiskUsed, Some(self.disk_used as f64)),
            (Signal::DiskTotal, Some(self.disk_total as f64)),
            (Signal::NetRxPerSec, self.net_rx_per_sec),
            (Signal::NetTxPerSec, self.net_tx_per_sec),
            (Signal::Uptime, Some(self.uptime_secs)),
            (Signal::Load1, self.load1),
        ];
        values
            .into_iter()
            .filter_map(|(signal, value)| {
                Some(Sample {
                    key: SeriesKey::host(signal),
                    at_ms,
                    value: value?,
                })
            })
            .collect()
    }
}
