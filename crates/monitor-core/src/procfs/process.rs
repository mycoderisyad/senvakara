//! One process from `/proc/<pid>/stat` and `/proc/<pid>/status`, and the
//! resource use of a process tree (MON-IMPL-13: a bare process, found from
//! its port or its name, is measured as the sum over its tree).
//!
//! Format from `proc_pid_stat(5)`: the second field, `comm`, is in
//! parentheses and may itself hold spaces and parentheses, so the fields
//! after it are counted from the last `)`. Both files are readable for
//! every process on a host without `hidepid` (MON-SPIKE-03).
//!
//! A sum over a tree is approximate, and the UI says so: shared pages are
//! counted once per process, and a child that exits between two readings
//! takes its CPU time with it.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The fields of `/proc/<pid>/stat` monitoring uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcStat {
    pub pid: u32,
    /// The executable's name, at most 15 bytes, as the kernel keeps it.
    pub comm: String,
    pub state: char,
    pub ppid: u32,
    /// CPU time in user and kernel mode, in clock ticks.
    pub utime: u64,
    pub stime: u64,
    /// Start time after boot in clock ticks: with the pid, it tells a
    /// process from a later one that reused the pid.
    pub starttime: u64,
}

/// Parses one `/proc/<pid>/stat` line. `None` when it is cut or malformed.
pub fn parse_proc_stat(text: &str) -> Option<ProcStat> {
    let line = text.lines().next()?;
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    if close < open {
        return None;
    }
    let pid = line[..open].trim().parse().ok()?;
    let comm = line[open + 1..close].to_string();
    // Fields after `comm`, counted from 3 as in proc_pid_stat(5).
    let rest: Vec<&str> = line[close + 1..].split_whitespace().collect();
    let field = |n: usize| rest.get(n - 3).copied();
    let number = |n: usize| field(n)?.parse::<u64>().ok();
    Some(ProcStat {
        pid,
        comm,
        state: field(3)?.chars().next()?,
        ppid: field(4)?.parse().ok()?,
        utime: number(14)?,
        stime: number(15)?,
        starttime: number(22)?,
    })
}

/// Resident memory from `/proc/<pid>/status` (`VmRSS:  1234 kB`), in
/// bytes. `None` for a kernel thread, which has no such line.
pub fn parse_vm_rss(status: &str) -> Option<u64> {
    status.lines().find_map(|line| {
        let rest = line.strip_prefix("VmRSS:")?;
        let mut fields = rest.split_whitespace();
        let kib: u64 = fields.next()?.parse().ok()?;
        (fields.next() == Some("kB")).then(|| kib.saturating_mul(1024))
    })
}

/// One process of a tree at one reading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcSample {
    pub pid: u32,
    pub starttime: u64,
    /// `utime + stime`, in clock ticks.
    pub cpu_ticks: u64,
    pub rss_bytes: Option<u64>,
}

impl ProcSample {
    pub fn new(stat: &ProcStat, rss_bytes: Option<u64>) -> Self {
        Self {
            pid: stat.pid,
            starttime: stat.starttime,
            cpu_ticks: stat.utime.saturating_add(stat.stime),
            rss_bytes,
        }
    }
}

/// Resident memory of a tree: the sum over its processes. `None` when no
/// process had a value.
pub fn tree_rss(samples: &[ProcSample]) -> Option<u64> {
    samples
        .iter()
        .filter_map(|sample| sample.rss_bytes)
        .fold(None, |sum, rss| {
            Some(sum.unwrap_or(0u64).saturating_add(rss))
        })
}

/// CPU use of a tree between two readings `secs` seconds apart, where 100
/// is one full core (as for a cgroup). Only processes present in both
/// readings count, matched by pid and start time, so a process that
/// started or ended in between neither adds a jump nor takes time away.
/// `None` when no process is in both, `secs` is not positive, or
/// `clk_tck` is zero.
pub fn tree_cpu_percent(
    prev: &[ProcSample],
    now: &[ProcSample],
    secs: f64,
    clk_tck: u64,
) -> Option<f64> {
    if !(secs.is_finite() && secs > 0.0) || clk_tck == 0 {
        return None;
    }
    let before: HashMap<(u32, u64), u64> = prev
        .iter()
        .map(|sample| ((sample.pid, sample.starttime), sample.cpu_ticks))
        .collect();
    let mut ticks = 0u64;
    let mut matched = false;
    for sample in now {
        if let Some(old) = before.get(&(sample.pid, sample.starttime)) {
            matched = true;
            ticks = ticks.saturating_add(sample.cpu_ticks.saturating_sub(*old));
        }
    }
    matched.then(|| ticks as f64 / clk_tck as f64 / secs * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NODE: &str = "4242 (node /srv/app) S 4200 4242 4200 0 -1 4194560 \
        2214 0 0 0 1500 250 0 0 20 0 11 0 98765 1100000000 23456 \
        18446744073709551615 1 1 0 0 0 0 0 4096 0 0 0 0 17 0 0 0 0 0 0\n";

    #[test]
    fn a_comm_with_spaces_and_parentheses_keeps_the_other_fields_in_place() {
        let stat = parse_proc_stat(NODE).unwrap();
        assert_eq!(stat.pid, 4242);
        assert_eq!(stat.comm, "node /srv/app");
        assert_eq!((stat.state, stat.ppid), ('S', 4200));
        assert_eq!((stat.utime, stat.stime, stat.starttime), (1500, 250, 98765));
        let odd = NODE.replace("(node /srv/app)", "(a) (b))");
        let stat = parse_proc_stat(&odd).unwrap();
        assert_eq!(stat.comm, "a) (b)");
        assert_eq!(stat.utime, 1500);
    }

    #[test]
    fn a_cut_or_garbled_stat_line_gives_nothing() {
        for cut in [0, 5, 20, 60, 84] {
            assert_eq!(parse_proc_stat(&NODE[..cut]), None, "{cut}");
        }
        assert_eq!(parse_proc_stat(")4242 (x S"), None);
        assert_eq!(parse_proc_stat("x (y) S 1 2"), None);
    }

    #[test]
    fn resident_memory_is_read_in_bytes_and_kernel_threads_have_none() {
        let status = "Name:\tnode\nVmPeak:\t  900 kB\nVmRSS:\t   23456 kB\nThreads:\t11\n";
        assert_eq!(parse_vm_rss(status), Some(23456 * 1024));
        assert_eq!(parse_vm_rss("Name:\tkworker/0:1\nThreads:\t1\n"), None);
        assert_eq!(parse_vm_rss("VmRSS:\t12 MB\n"), None);
    }

    fn sample(pid: u32, starttime: u64, cpu_ticks: u64) -> ProcSample {
        ProcSample {
            pid,
            starttime,
            cpu_ticks,
            rss_bytes: Some(1024),
        }
    }

    #[test]
    fn tree_cpu_counts_only_processes_seen_in_both_readings() {
        let prev = [sample(1, 10, 100), sample(2, 20, 50), sample(3, 30, 900)];
        // 3 ended, 4 started, 2's pid was reused by a new process.
        let now = [sample(1, 10, 300), sample(2, 99, 5), sample(4, 40, 70)];
        // 200 ticks at 100 per second over 2 s: one core.
        assert_eq!(tree_cpu_percent(&prev, &now, 2.0, 100), Some(100.0));
        assert_eq!(tree_cpu_percent(&prev, &[sample(4, 40, 1)], 2.0, 100), None);
        assert_eq!(tree_cpu_percent(&prev, &now, 0.0, 100), None);
        assert_eq!(tree_cpu_percent(&prev, &now, 2.0, 0), None);
        assert_eq!(tree_rss(&now), Some(3 * 1024));
        assert_eq!(tree_rss(&[]), None);
    }
}
