//! Host counters from `/proc` (MON-IMPL-10), and rates between two samples.
//!
//! Formats from the kernel documentation: `filesystems/proc.rst` (`stat`,
//! `meminfo`, `loadavg`, `uptime`, `net/dev`), `admin-guide/iostats.rst`
//! (`diskstats`) and `accounting/psi.rst` (`pressure/*`), plus POSIX
//! `df -P` output. Every parser takes the file's text, skips lines it does
//! not understand and never panics; a missing value is `None` or `0` as the
//! type says.
//!
//! One process and the sum over a process tree are read too (MON-IMPL-13).
//!
//! [`host`] keeps the snapshot of the desktop's host card (MON-IMPL-01),
//! moved here from the former `senvakara-metrics` crate (ADR-049).

pub mod host;

mod df;
mod diskstats;
mod loadavg;
mod meminfo;
mod netdev;
mod pressure;
mod process;
mod rate;
mod stat;
mod uptime;

#[cfg(test)]
mod tests;

pub use df::{parse_df, DfEntry};
pub use diskstats::{disk_rates, parse_diskstats, DiskRates, DiskStat, SECTOR_BYTES};
pub use host::{derive, parse_linux, Metrics, Snapshot, LINUX_COMMAND};
pub use loadavg::{parse_loadavg, LoadAvg};
pub use meminfo::{parse_meminfo, MemInfo};
pub use netdev::{parse_net_dev, NetDev};
pub use pressure::{parse_pressure, Pressure, PressureLine};
pub use process::{
    parse_proc_stat, parse_vm_rss, tree_cpu_percent, tree_rss, ProcSample, ProcStat,
};
pub use rate::{counter_delta, per_sec, restarted};
pub use stat::{busy_percent, parse_stat, CpuTimes, Stat};
pub use uptime::{parse_uptime, Uptime};

/// The whitespace-separated fields of a line that parse as numbers, in
/// order; other fields are dropped. This is how the first host metrics
/// read `/proc`, kept so their values do not change.
fn numbers<T: std::str::FromStr>(text: &str) -> Vec<T> {
    text.split_whitespace()
        .filter_map(|field| field.parse().ok())
        .collect()
}
