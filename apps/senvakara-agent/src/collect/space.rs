//! Which mounted filesystems have a disk-space series, from
//! `/proc/self/mounts` (`proc_pid_mounts(5)`: device, mount point, type,
//! options, then two numbers; a space in a field is written `\040`).

use senvakara_monitor_core::model::Subject;

/// Most filesystems measured per tick.
pub(super) const MAX_FILESYSTEMS: usize = 64;

/// Types that look like a block device but hold no data of the host's own:
/// read-only images (snaps) and ISO images.
const SKIPPED_TYPES: [&str; 3] = ["squashfs", "iso9660", "erofs"];

/// One filesystem to measure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Filesystem {
    /// Where it is mounted; `statvfs` is asked here.
    pub(super) mount: String,
    /// The series subject: the device, as `disk:<name>`.
    pub(super) subject: Subject,
}

/// The filesystems on block devices (`/dev/...`), each device once at its
/// shortest mount point (a btrfs subvolume or a bind mount shares the
/// device's space), in the order of the mount table.
pub(super) fn filesystems(mounts: &str) -> Vec<Filesystem> {
    let mut out: Vec<(String, Filesystem)> = Vec::new();
    for line in mounts.lines() {
        let mut fields = line.split_whitespace();
        let (Some(device), Some(mount), Some(kind)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if SKIPPED_TYPES.contains(&kind) || is_user_fuse(kind) {
            continue;
        }
        let Some(name) = device.strip_prefix("/dev/") else {
            continue;
        };
        let mount = unescape(mount);
        // `/dev/mapper/vg-root` is named after its last part.
        let name = name.rsplit('/').next().unwrap_or(name);
        let Some(subject) = Subject::disk(&unescape(name)) else {
            continue;
        };
        let full = out.len() >= MAX_FILESYSTEMS;
        match out.iter_mut().find(|(seen, _)| seen == device) {
            Some((_, known)) if mount.len() < known.mount.len() => known.mount = mount,
            Some(_) => {}
            None if !full => out.push((device.to_string(), Filesystem { mount, subject })),
            None => {}
        }
    }
    out.into_iter().map(|(_, fs)| fs).collect()
}

/// A FUSE mount any user can make with `fusermount`: `fuse` or
/// `fuse.<subtype>`. Its source field is whatever the user wrote, `/dev/...`
/// included, and its daemon answers `statvfs`, so it could stall the
/// collector or report made-up sizes. `fuseblk` (ntfs-3g and the like)
/// needs root and stays.
fn is_user_fuse(kind: &str) -> bool {
    kind == "fuse" || kind.starts_with("fuse.")
}

/// Undoes the octal escapes of the mount table (`\040` for a space).
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = bytes
            .get(i + 1..i + 4)
            .filter(|digits| bytes[i] == b'\\' && digits.iter().all(|d| (b'0'..=b'7').contains(d)));
        match octal {
            Some(digits) => {
                let value = digits.iter().fold(0u32, |n, d| n * 8 + u32::from(d - b'0'));
                out.push(value.min(255) as u8);
                i += 4;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTS: &str = "\
sysfs /sys sysfs rw,nosuid 0 0
/dev/vda3 / btrfs rw,relatime,subvol=/root 0 0
/dev/vda3 /home btrfs rw,relatime,subvol=/home 0 0
/dev/vda2 /boot ext4 rw,relatime 0 0
/dev/loop3 /snap/core/1 squashfs ro 0 0
/dev/sr0 /media/cd iso9660 ro 0 0
/dev/mapper/ubuntu--vg-data /srv/my\\040data ext4 rw 0 0
tmpfs /run tmpfs rw 0 0
";

    #[test]
    fn each_block_device_is_measured_once_at_its_shortest_mount() {
        let found = filesystems(MOUNTS);
        let pairs: Vec<(String, String)> = found
            .iter()
            .map(|fs| (fs.mount.clone(), fs.subject.name()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("/".to_string(), "disk:vda3".to_string()),
                ("/boot".to_string(), "disk:vda2".to_string()),
                (
                    "/srv/my data".to_string(),
                    "disk:ubuntu--vg-data".to_string()
                ),
            ]
        );
    }

    #[test]
    fn a_fuse_mount_that_names_a_block_device_is_not_measured() {
        // Any user may mount FUSE and name its source `/dev/...`; its
        // daemon could stall `statvfs` or make up the sizes.
        let mounts = "\
/dev/vda3 / ext4 rw 0 0
/dev/evil /srv/x fuse rw,nosuid,nodev 0 0
/dev/vda3 /a fuse.sshfs rw,nosuid,nodev 0 0
/dev/sdb1 /mnt/win fuseblk rw 0 0
";
        let mounts: Vec<String> = filesystems(mounts).into_iter().map(|fs| fs.mount).collect();
        assert_eq!(mounts, ["/", "/mnt/win"]);
    }

    #[test]
    fn a_cut_or_odd_mount_table_gives_what_it_can() {
        assert!(filesystems("/dev/sda1").is_empty());
        assert!(filesystems("").is_empty());
        assert_eq!(unescape("a\\040b\\"), "a b\\");
        assert_eq!(unescape("\\0"), "\\0");
    }
}
