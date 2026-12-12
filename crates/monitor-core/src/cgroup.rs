//! Cgroup v2 files of containers and units (MON-IMPL-10, MON-IMPL-13).
//!
//! Formats from the kernel's `admin-guide/cgroup-v2.rst`; paths from
//! MON-SPIKE-03 (observed on Ubuntu 24.04 and Fedora 45, systemd driver)
//! and Docker's runtime metrics page (`docker/<id>`, cgroupfs driver, not
//! observed). Every cgroup file is readable by any user. A host on cgroup
//! v1 or the hybrid layout is detected so callers say "not supported"
//! instead of showing zeros (MONITORING.md §4.3).
//!
//! Like [`crate::procfs`], every parser takes the file's text and never
//! panics; a cut or malformed file gives `None` or skips the line.

mod files;
mod path;
mod usage;
mod version;

#[cfg(test)]
mod tests;

pub use crate::procfs::{parse_pressure, Pressure, PressureLine};
pub use files::{
    parse_cpu_stat, parse_io_stat, parse_memory_events, parse_memory_max, parse_memory_stat,
    parse_single, CpuStat, IoStat, MemoryEvents, MemoryMax, MemoryStat,
};
pub use path::{classify, parse_proc_cgroup, CgroupKind};
pub use usage::{usage_rates, Usage, UsageRates, FILES};
pub use version::{detect, detect_from_proc_cgroup, CgroupVersion};
