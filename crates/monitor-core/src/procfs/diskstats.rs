//! `/proc/diskstats` (`admin-guide/iostats.rst`): I/O counters per block
//! device and partition.

use serde::{Deserialize, Serialize};

use super::per_sec;

/// Bytes per sector in `diskstats`: always the UNIX 512-byte sector, not
/// the device's (`block/stat.rst`).
pub const SECTOR_BYTES: u64 = 512;

/// The counters of one device since boot. Kernels since 4.18 and 5.5 add
/// discard and flush columns, which are not read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskStat {
    pub major: u32,
    pub minor: u32,
    pub name: String,
    pub reads: u64,
    pub sectors_read: u64,
    pub read_ms: u64,
    pub writes: u64,
    pub sectors_written: u64,
    pub write_ms: u64,
    /// I/Os in flight now; the only column that is not a counter.
    pub in_flight: u64,
    /// Milliseconds the device had I/O in flight.
    pub io_ms: u64,
    pub weighted_io_ms: u64,
}

fn line(line: &str) -> Option<DiskStat> {
    let mut fields = line.split_whitespace();
    let major = fields.next()?.parse().ok()?;
    let minor = fields.next()?.parse().ok()?;
    let name = fields.next()?.to_string();
    let mut v = [0u64; 11];
    for slot in &mut v {
        *slot = fields.next()?.parse().ok()?;
    }
    Some(DiskStat {
        major,
        minor,
        name,
        reads: v[0],
        sectors_read: v[2],
        read_ms: v[3],
        writes: v[4],
        sectors_written: v[6],
        write_ms: v[7],
        in_flight: v[8],
        io_ms: v[9],
        weighted_io_ms: v[10],
    })
}

/// Parses `/proc/diskstats`. A line with fewer than the eleven classic
/// counters, or with a field that is not a number, is skipped.
pub fn parse_diskstats(text: &str) -> Vec<DiskStat> {
    text.lines().filter_map(line).collect()
}

/// Rates of one device between two readings. A field is `None` when its
/// counter went down (the device was removed and added again).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskRates {
    pub name: String,
    pub read_bytes_per_sec: Option<f64>,
    pub write_bytes_per_sec: Option<f64>,
    /// Share of the interval with I/O in flight, 0 to 100.
    pub busy_percent: Option<f64>,
}

/// Rates of every device present in both readings, in the order of `now`.
pub fn disk_rates(prev: &[DiskStat], now: &[DiskStat], secs: f64) -> Vec<DiskRates> {
    now.iter()
        .filter_map(|disk| {
            let before = prev.iter().find(|p| p.name == disk.name)?;
            let bytes = |a: u64, b: u64| {
                per_sec(
                    a.saturating_mul(SECTOR_BYTES),
                    b.saturating_mul(SECTOR_BYTES),
                    secs,
                )
            };
            Some(DiskRates {
                name: disk.name.clone(),
                read_bytes_per_sec: bytes(before.sectors_read, disk.sectors_read),
                write_bytes_per_sec: bytes(before.sectors_written, disk.sectors_written),
                busy_percent: per_sec(before.io_ms, disk.io_ms, secs)
                    .map(|ms_per_sec| (ms_per_sec / 10.0).clamp(0.0, 100.0)),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "   8       0 sda 23973 4496 1531796 12532 23861 22150 3444128 25030 0 13083 37762 0 0 0 0 3130 199\n";
    const B: &str = "   8       0 sda 23983 4496 1531896 12540 23871 22150 3444228 25040 0 13583 37800 0 0 0 0 3130 199\n";

    #[test]
    fn a_device_line_is_read() {
        let disks = parse_diskstats(A);
        assert_eq!(disks.len(), 1);
        let sda = &disks[0];
        assert_eq!((sda.major, sda.minor, sda.name.as_str()), (8, 0, "sda"));
        assert_eq!((sda.sectors_read, sda.sectors_written), (1531796, 3444128));
        assert_eq!(sda.io_ms, 13083);
    }

    #[test]
    fn rates_are_bytes_per_second_and_busy_share() {
        let rates = disk_rates(&parse_diskstats(A), &parse_diskstats(B), 5.0);
        assert_eq!(rates[0].read_bytes_per_sec, Some(100.0 * 512.0 / 5.0));
        assert_eq!(rates[0].write_bytes_per_sec, Some(100.0 * 512.0 / 5.0));
        assert_eq!(rates[0].busy_percent, Some(10.0));
        let back = disk_rates(&parse_diskstats(B), &parse_diskstats(A), 5.0);
        assert_eq!(back[0].read_bytes_per_sec, None, "counter went down");
    }

    #[test]
    fn short_or_garbage_lines_are_skipped() {
        let text = "8 0 sda 1 2 3 4 5 6 7 8 9 10\n8 x sdb 1 2 3 4 5 6 7 8 9 10 11\n\
                    8 0\n\n8 1 sda1 1 2 3 4 5 6 7 8 9 10 11\n";
        let names: Vec<String> = parse_diskstats(text).into_iter().map(|d| d.name).collect();
        assert_eq!(names, ["sda1"]);
    }
}
