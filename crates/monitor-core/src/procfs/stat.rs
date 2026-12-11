//! `/proc/stat`: CPU time in clock ticks, boot time, process counts.

use serde::{Deserialize, Serialize};

use super::numbers;

/// The time columns of one `cpu` line, in clock ticks (USER_HZ). Columns
/// the kernel did not print are zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuTimes {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
    /// Already counted in `user` (proc.rst), so not part of [`Self::total`].
    pub guest: u64,
    /// Already counted in `nice`.
    pub guest_nice: u64,
}

impl CpuTimes {
    /// Reads the fields after the `cpu` or `cpuN` label. Fields that are
    /// not numbers are dropped, so the rest shift left (the behaviour of
    /// the first host metrics, kept so values do not change).
    fn from_fields(rest: &str) -> Self {
        let v: Vec<u64> = numbers(rest);
        let at = |i: usize| v.get(i).copied().unwrap_or(0);
        Self {
            user: at(0),
            nice: at(1),
            system: at(2),
            idle: at(3),
            iowait: at(4),
            irq: at(5),
            softirq: at(6),
            steal: at(7),
            guest: at(8),
            guest_nice: at(9),
        }
    }

    /// All ticks: the first eight columns (guest time is inside user).
    pub fn total(&self) -> u64 {
        [
            self.user,
            self.nice,
            self.system,
            self.idle,
            self.iowait,
            self.irq,
            self.softirq,
            self.steal,
        ]
        .iter()
        .fold(0u64, |sum, v| sum.saturating_add(*v))
    }

    /// Idle and I/O wait ticks.
    pub fn idle_all(&self) -> u64 {
        self.idle.saturating_add(self.iowait)
    }
}

/// The parts of `/proc/stat` monitoring uses.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stat {
    /// The aggregate `cpu` line; `None` when absent.
    pub cpu: Option<CpuTimes>,
    /// The `cpuN` lines in file order.
    pub cpus: Vec<CpuTimes>,
    /// `btime`: boot time in seconds since the epoch. A new value means the
    /// host restarted.
    pub boot_time: Option<u64>,
    pub context_switches: Option<u64>,
    /// `processes`: forks since boot.
    pub forks: Option<u64>,
    pub procs_running: Option<u64>,
    pub procs_blocked: Option<u64>,
}

/// The aggregate `cpu` line of one line, if it is one.
pub(super) fn cpu_line(line: &str) -> Option<CpuTimes> {
    line.strip_prefix("cpu ").map(CpuTimes::from_fields)
}

/// Parses `/proc/stat`. Other lines are ignored.
pub fn parse_stat(text: &str) -> Stat {
    let mut stat = Stat::default();
    for line in text.lines() {
        if let Some(times) = cpu_line(line) {
            stat.cpu = Some(times);
            continue;
        }
        let Some((label, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let value = || rest.trim().parse::<u64>().ok();
        match label {
            "btime" => stat.boot_time = value(),
            "ctxt" => stat.context_switches = value(),
            "processes" => stat.forks = value(),
            "procs_running" => stat.procs_running = value(),
            "procs_blocked" => stat.procs_blocked = value(),
            _ => {
                let is_cpu_n = label
                    .strip_prefix("cpu")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
                if is_cpu_n {
                    stat.cpus.push(CpuTimes::from_fields(rest));
                }
            }
        }
    }
    stat
}

/// Busy share of the CPU time between two readings of total and idle
/// ticks, 0 to 100. `None` when no tick passed or the counters went down
/// (a restart).
pub fn busy_percent(prev_total: u64, prev_idle: u64, now_total: u64, now_idle: u64) -> Option<f64> {
    let total = now_total.saturating_sub(prev_total);
    let idle = now_idle.saturating_sub(prev_idle);
    if total == 0 {
        return None;
    }
    let busy = (total - idle.min(total)) as f64 / total as f64 * 100.0;
    Some(busy.clamp(0.0, 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_aggregate_line_and_counts_are_read() {
        let stat = parse_stat(
            "cpu  14439 764 4079 715182 902 0 32 107 0 0\n\
             cpu0 14439 764 4079 715182 902 0 32 107 0 0\n\
             btime 1796977803\nprocs_running 2\n",
        );
        let cpu = stat.cpu.unwrap();
        assert_eq!(cpu.total(), 14439 + 764 + 4079 + 715182 + 902 + 32 + 107);
        assert_eq!(cpu.idle_all(), 715182 + 902);
        assert_eq!(stat.cpus.len(), 1);
        assert_eq!(stat.boot_time, Some(1796977803));
        assert_eq!(stat.procs_running, Some(2));
    }

    #[test]
    fn an_old_kernel_with_four_columns_reads_the_rest_as_zero() {
        let cpu = parse_stat("cpu 10 0 5 100\n").cpu.unwrap();
        assert_eq!((cpu.total(), cpu.idle_all(), cpu.steal), (115, 100, 0));
    }

    #[test]
    fn huge_columns_saturate_instead_of_overflowing() {
        let max = u64::MAX;
        let cpu = parse_stat(&format!("cpu {max} {max} {max} {max} {max}\n"))
            .cpu
            .unwrap();
        assert_eq!(cpu.total(), u64::MAX);
        assert_eq!(cpu.idle_all(), u64::MAX);
    }

    #[test]
    fn busy_share_needs_ticks_that_went_up() {
        assert_eq!(busy_percent(1000, 800, 1100, 850), Some(50.0));
        assert_eq!(busy_percent(1000, 800, 1000, 800), None);
        assert_eq!(busy_percent(1000, 800, 10, 5), None, "restart");
        assert_eq!(busy_percent(0, 0, 100, 500), Some(0.0), "idle > total");
    }
}
