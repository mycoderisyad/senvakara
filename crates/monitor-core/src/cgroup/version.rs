//! Which cgroup layout a host uses, so a v1 host says "not supported"
//! instead of showing zeros (MONITORING.md §4.3: cgroup v2 only at first).
//!
//! From `/proc/self/mounts` (or `/proc/mounts`): unified v2 mounts
//! `cgroup2` at `/sys/fs/cgroup`; v1 mounts a `tmpfs` there with one
//! `cgroup` mount per controller below it; systemd's hybrid layout adds a
//! `cgroup2` at `/sys/fs/cgroup/unified` that holds no controllers.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CgroupVersion {
    /// Unified hierarchy: per-unit and per-container use is readable.
    V2,
    /// v1 controllers with a v2 hierarchy beside them: not supported.
    Hybrid,
    /// v1 only: not supported.
    V1,
    /// No cgroup mount was found in the text.
    Unknown,
}

impl CgroupVersion {
    /// True when this crate's cgroup parsers apply.
    pub fn is_supported(self) -> bool {
        self == Self::V2
    }
}

/// Detects the layout from the text of `/proc/self/mounts`.
pub fn detect(mounts: &str) -> CgroupVersion {
    let mut v2_at_root = false;
    let mut v2_elsewhere = false;
    let mut v1 = false;
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        let (Some(_device), Some(target), Some(fstype)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        match fstype {
            "cgroup2" if target == "/sys/fs/cgroup" => v2_at_root = true,
            "cgroup2" => v2_elsewhere = true,
            "cgroup" => v1 = true,
            _ => {}
        }
    }
    match (v2_at_root, v1, v2_elsewhere) {
        (true, _, _) => CgroupVersion::V2,
        (false, true, true) => CgroupVersion::Hybrid,
        (false, true, false) => CgroupVersion::V1,
        (false, false, _) => CgroupVersion::Unknown,
    }
}

/// Detects the layout from a process's `/proc/<pid>/cgroup`: a v2-only host
/// lists one `0::` line, a v1 host one line per controller hierarchy.
pub fn detect_from_proc_cgroup(text: &str) -> CgroupVersion {
    let mut v2 = false;
    let mut v1 = false;
    for line in text.lines() {
        let mut parts = line.trim_end().splitn(3, ':');
        let (Some(id), Some(controllers), Some(_path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if id == "0" && controllers.is_empty() {
            v2 = true;
        } else if id.parse::<u32>().is_ok() {
            v1 = true;
        }
    }
    match (v2, v1) {
        (true, false) => CgroupVersion::V2,
        (true, true) => CgroupVersion::Hybrid,
        (false, true) => CgroupVersion::V1,
        (false, false) => CgroupVersion::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_unified_hierarchy_is_supported() {
        assert!(CgroupVersion::V2.is_supported());
        for version in [
            CgroupVersion::Hybrid,
            CgroupVersion::V1,
            CgroupVersion::Unknown,
        ] {
            assert!(!version.is_supported());
        }
    }

    #[test]
    fn garbage_is_unknown_not_a_guess() {
        for text in ["", "cgroup2", "\n\n", "x y\n", "0:", "a:b:c\n"] {
            assert_eq!(detect(text), CgroupVersion::Unknown, "{text:?}");
            assert_eq!(
                detect_from_proc_cgroup(text),
                CgroupVersion::Unknown,
                "{text:?}"
            );
        }
    }
}
