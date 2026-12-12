//! `/proc/meminfo`, in bytes.

use serde::{Deserialize, Serialize};

/// The fields monitoring uses, in bytes; an absent field is 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemInfo {
    pub total: u64,
    pub free: u64,
    /// `MemAvailable`: what can be given to programs without swapping.
    pub available: u64,
    pub buffers: u64,
    pub cached: u64,
    pub shmem: u64,
    pub s_reclaimable: u64,
    pub swap_total: u64,
    pub swap_free: u64,
}

/// One `Key: value [kB]` line as the key and the value in bytes.
///
/// The kernel prints every size in kB; only the `HugePages_*` lines are
/// counts. A size whose unit was cut off (`k`, or nothing) is still read as
/// kB, as the first host metrics did; a line with more than a value and a
/// unit is not this file's.
pub(super) fn line(line: &str) -> Option<(&str, u64)> {
    let (key, rest) = line.split_once(':')?;
    let mut fields = rest.split_whitespace();
    let value: u64 = fields.next()?.parse().ok()?;
    let _unit = fields.next();
    if fields.next().is_some() {
        return None;
    }
    let bytes = if key.starts_with("HugePages_") {
        value
    } else {
        value.saturating_mul(1024)
    };
    Some((key.trim(), bytes))
}

/// Parses `/proc/meminfo`. Lines in another shape are ignored.
pub fn parse_meminfo(text: &str) -> MemInfo {
    let mut info = MemInfo::default();
    for (key, bytes) in text.lines().filter_map(line) {
        let field = match key {
            "MemTotal" => &mut info.total,
            "MemFree" => &mut info.free,
            "MemAvailable" => &mut info.available,
            "Buffers" => &mut info.buffers,
            "Cached" => &mut info.cached,
            "Shmem" => &mut info.shmem,
            "SReclaimable" => &mut info.s_reclaimable,
            "SwapTotal" => &mut info.swap_total,
            "SwapFree" => &mut info.swap_free,
            _ => continue,
        };
        *field = bytes;
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_read_in_bytes() {
        let info = parse_meminfo(
            "MemTotal:         984552 kB\nMemAvailable:     601328 kB\n\
             HugePages_Total:       0\nSwapFree:        489468 kB\n",
        );
        assert_eq!(info.total, 984552 * 1024);
        assert_eq!(info.available, 601328 * 1024);
        assert_eq!(info.swap_free, 489468 * 1024);
    }

    #[test]
    fn lines_of_another_shape_are_ignored() {
        let info = parse_meminfo(
            "MemTotal: lots kB\nMemFree: 1 2 3\n  eth0: 1 2 3 4 5 6 7 8 9\n\
             MemAvailable: 18446744073709551615 kB\n",
        );
        assert_eq!(info.total, 0);
        assert_eq!(info.free, 0);
        assert_eq!(info.available, u64::MAX, "saturates");
    }
}
