//! Output of `df -P -B1` (POSIX format, sizes in bytes).
//!
//! ```text
//! Filesystem     1-blocks        Used    Available Capacity Mounted on
//! /dev/sda3      237279117312 69628162048 164496904192      30% /
//! ```

use serde::{Deserialize, Serialize};

/// One filesystem line.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DfEntry {
    pub filesystem: String,
    pub total: u64,
    pub used: u64,
    pub available: u64,
    /// The mount point; one with spaces is joined back with single spaces.
    pub mount: String,
}

pub(super) fn line(line: &str) -> Option<DfEntry> {
    let f: Vec<&str> = line.split_whitespace().collect();
    if f.len() < 6 {
        return None;
    }
    Some(DfEntry {
        filesystem: f[0].to_string(),
        total: f[1].parse().ok()?,
        used: f[2].parse().ok()?,
        available: f[3].parse().ok()?,
        mount: f[5..].join(" "),
    })
}

/// Parses `df -P -B1` output. The header and any line whose sizes are not
/// numbers are skipped.
pub fn parse_df(text: &str) -> Vec<DfEntry> {
    text.lines().filter_map(line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_is_skipped_and_sizes_read_in_bytes() {
        let all = parse_df(
            "Filesystem     1-blocks        Used    Available Capacity Mounted on\n\
             /dev/sda3      237279117312 69628162048 164496904192      30% /\n\
             tmpfs 100 1 99 1% /run/my disk\n",
        );
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0].total, all[0].used, all[0].mount.as_str()),
            (237279117312, 69628162048, "/")
        );
        assert_eq!(all[1].mount, "/run/my disk");
    }

    #[test]
    fn a_cut_line_is_skipped() {
        assert!(parse_df("/dev/sda3 2372791 6962 1644 30%").is_empty());
        assert!(parse_df("/dev/sda3 x 1 2 3% /").is_empty());
    }
}
