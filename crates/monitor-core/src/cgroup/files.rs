//! Parsers of the single cgroup v2 files.
//!
//! Three formats (`cgroup-v2.rst`, "Format"): a single value
//! (`memory.current`), flat keyed (`key value` per line: `cpu.stat`,
//! `memory.stat`, `memory.events`) and nested keyed (`8:0 rbytes=1
//! wbytes=2`: `io.stat`).

use serde::{Deserialize, Serialize};

/// A single-value file such as `memory.current` or `pids.current`.
/// `None` when the first line is not one unsigned number.
pub fn parse_single(text: &str) -> Option<u64> {
    text.lines().next()?.trim().parse().ok()
}

/// `memory.max`: a byte count, or `max` for no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryMax {
    Unlimited,
    Bytes(u64),
}

impl MemoryMax {
    /// The limit in bytes, or `None` for no limit.
    pub fn bytes(self) -> Option<u64> {
        match self {
            Self::Unlimited => None,
            Self::Bytes(bytes) => Some(bytes),
        }
    }
}

/// Parses `memory.max` (also `memory.high`, `pids.max`).
pub fn parse_memory_max(text: &str) -> Option<MemoryMax> {
    match text.lines().next()?.trim() {
        "max" => Some(MemoryMax::Unlimited),
        value => value.parse().ok().map(MemoryMax::Bytes),
    }
}

/// The `key value` pairs of a flat keyed file whose value is a number.
fn flat(text: &str) -> impl Iterator<Item = (&str, u64)> {
    text.lines().filter_map(|line| {
        let mut fields = line.split_whitespace();
        let key = fields.next()?;
        let value = fields.next()?.parse().ok()?;
        fields.next().is_none().then_some((key, value))
    })
}

/// `cpu.stat`. The `usage`, `user` and `system` keys are always there; the
/// throttling keys only with the `cpu` controller enabled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuStat {
    pub usage_usec: u64,
    pub user_usec: u64,
    pub system_usec: u64,
    pub nr_periods: u64,
    pub nr_throttled: u64,
    pub throttled_usec: u64,
}

/// Parses `cpu.stat`. `None` without a `usage_usec` line.
pub fn parse_cpu_stat(text: &str) -> Option<CpuStat> {
    let mut stat = CpuStat::default();
    let mut has_usage = false;
    for (key, value) in flat(text) {
        match key {
            "usage_usec" => {
                stat.usage_usec = value;
                has_usage = true;
            }
            "user_usec" => stat.user_usec = value,
            "system_usec" => stat.system_usec = value,
            "nr_periods" => stat.nr_periods = value,
            "nr_throttled" => stat.nr_throttled = value,
            "throttled_usec" => stat.throttled_usec = value,
            _ => {}
        }
    }
    has_usage.then_some(stat)
}

/// The parts of `memory.stat` monitoring uses, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryStat {
    pub anon: u64,
    /// Page cache, including tmpfs and shared memory.
    pub file: u64,
    pub kernel: u64,
    pub shmem: u64,
    pub active_file: u64,
    /// Page cache on the inactive list: what the kernel reclaims first.
    pub inactive_file: u64,
    pub slab_reclaimable: u64,
}

/// Parses `memory.stat`. `None` when none of its keys is present.
pub fn parse_memory_stat(text: &str) -> Option<MemoryStat> {
    let mut stat = MemoryStat::default();
    let mut any = false;
    for (key, value) in flat(text) {
        let field = match key {
            "anon" => &mut stat.anon,
            "file" => &mut stat.file,
            "kernel" => &mut stat.kernel,
            "shmem" => &mut stat.shmem,
            "active_file" => &mut stat.active_file,
            "inactive_file" => &mut stat.inactive_file,
            "slab_reclaimable" => &mut stat.slab_reclaimable,
            _ => continue,
        };
        *field = value;
        any = true;
    }
    any.then_some(stat)
}

/// `memory.events`: how often each boundary was hit since the cgroup was
/// created. Counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEvents {
    pub low: u64,
    pub high: u64,
    /// Times usage was about to go over `memory.max`.
    pub max: u64,
    /// Times the OOM killer was invoked for the cgroup.
    pub oom: u64,
    /// Processes killed by it.
    pub oom_kill: u64,
}

/// Parses `memory.events`. `None` when none of its keys is present.
pub fn parse_memory_events(text: &str) -> Option<MemoryEvents> {
    let mut events = MemoryEvents::default();
    let mut any = false;
    for (key, value) in flat(text) {
        let field = match key {
            "low" => &mut events.low,
            "high" => &mut events.high,
            "max" => &mut events.max,
            "oom" => &mut events.oom,
            "oom_kill" => &mut events.oom_kill,
            _ => continue,
        };
        *field = value;
        any = true;
    }
    any.then_some(events)
}

/// One device line of `io.stat`. Byte and operation counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IoStat {
    pub major: u32,
    pub minor: u32,
    pub rbytes: u64,
    pub wbytes: u64,
    pub rios: u64,
    pub wios: u64,
    pub dbytes: u64,
    pub dios: u64,
}

fn io_line(line: &str) -> Option<IoStat> {
    let mut fields = line.split_whitespace();
    let (major, minor) = fields.next()?.split_once(':')?;
    let mut io = IoStat {
        major: major.parse().ok()?,
        minor: minor.parse().ok()?,
        ..Default::default()
    };
    for field in fields {
        let (key, value) = field.split_once('=')?;
        let field = match key {
            "rbytes" => &mut io.rbytes,
            "wbytes" => &mut io.wbytes,
            "rios" => &mut io.rios,
            "wios" => &mut io.wios,
            "dbytes" => &mut io.dbytes,
            "dios" => &mut io.dios,
            // Keys added by later kernels (cost.*, latency) are skipped.
            _ => continue,
        };
        *field = value.parse().ok()?;
    }
    Some(io)
}

/// Parses `io.stat`, one entry per device; an empty file (no I/O yet) is
/// an empty list. A malformed line is skipped.
pub fn parse_io_stat(text: &str) -> Vec<IoStat> {
    text.lines().filter_map(io_line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_values_and_the_unlimited_maximum_are_read() {
        assert_eq!(parse_single("8515584\n"), Some(8515584));
        assert_eq!(parse_single("8515584\r\n"), Some(8515584));
        assert_eq!(parse_single(""), None);
        assert_eq!(parse_single("-1"), None);
        assert_eq!(parse_memory_max("max\n"), Some(MemoryMax::Unlimited));
        assert_eq!(
            parse_memory_max("67108864\n"),
            Some(MemoryMax::Bytes(67108864))
        );
        assert_eq!(parse_memory_max("ma"), None);
    }

    #[test]
    fn cpu_stat_needs_its_usage_line() {
        let stat = parse_cpu_stat("usage_usec 10\nuser_usec 6\nsystem_usec 4\n").unwrap();
        assert_eq!((stat.usage_usec, stat.user_usec), (10, 6));
        assert_eq!(parse_cpu_stat("user_usec 6\n"), None);
        assert_eq!(parse_cpu_stat("usage_usec\n"), None);
    }

    #[test]
    fn io_stat_reads_every_device_and_skips_bad_lines() {
        let io = parse_io_stat(
            "8:0 rbytes=3706880 wbytes=16384 rios=104 wios=4 dbytes=0 dios=0\n\
             8:16 rbytes=233472 wbytes=1052672 rios=57 wios=257 dbytes=0 dios=0\n\
             8:32 rbytes=x\n8 rbytes=1\n259:0 rbytes=5 cost.usage=9\n",
        );
        assert_eq!(io.len(), 3);
        assert_eq!((io[0].major, io[0].minor, io[0].rbytes), (8, 0, 3706880));
        assert_eq!(io[2].rbytes, 5);
        assert!(parse_io_stat("").is_empty());
    }
}
