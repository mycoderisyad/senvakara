//! Bounded reads of `/proc`, `/sys/fs/cgroup` and filesystem sizes.

use std::io::{self, Read};
use std::sync::Arc;

/// Most bytes read of one `/proc` file. `/proc/stat` of a 256-CPU host is
/// about 40 KiB; a longer file is cut and its last line dropped by the
/// parsers.
pub const PROC_FILE_CAP: usize = 256 * 1024;

/// Most bytes read of one cgroup file (`memory.stat` is about 1.5 KiB,
/// `io.stat` one line per device).
pub const CGROUP_FILE_CAP: usize = 64 * 1024;

/// Most entries listed of one directory.
pub const MAX_DIR_ENTRIES: usize = 4096;

/// Sizes of one mounted filesystem, in bytes, as `statvfs` gives them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    /// Free blocks, the root reserve included (`f_bfree`).
    pub free: u64,
    /// Free for unprivileged users (`f_bavail`).
    pub available: u64,
}

impl Space {
    /// Used bytes as `df` counts them: total minus free.
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }
}

/// Where a collector reads. Paths are absolute Linux paths.
pub trait Files: Send + Sync {
    /// The file's text, at most `cap` bytes, invalid UTF-8 replaced.
    fn read(&self, path: &str, cap: usize) -> io::Result<String>;

    /// The names in a directory, at most [`MAX_DIR_ENTRIES`], sorted.
    fn list(&self, path: &str) -> io::Result<Vec<String>>;

    /// The sizes of the filesystem mounted at `path`.
    fn space(&self, path: &str) -> io::Result<Space>;
}

impl<T: Files + ?Sized> Files for Arc<T> {
    fn read(&self, path: &str, cap: usize) -> io::Result<String> {
        (**self).read(path, cap)
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        (**self).list(path)
    }

    fn space(&self, path: &str) -> io::Result<Space> {
        (**self).space(path)
    }
}

/// The host's own files.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemFiles;

impl Files for SystemFiles {
    fn read(&self, path: &str, cap: usize) -> io::Result<String> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(cap as u64)
            .read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(path)?.take(MAX_DIR_ENTRIES) {
            names.push(entry?.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    #[cfg(target_os = "linux")]
    fn space(&self, path: &str) -> io::Result<Space> {
        let stat = rustix::fs::statvfs(path)?;
        let block = stat.f_frsize;
        Ok(Space {
            total: stat.f_blocks.saturating_mul(block),
            free: stat.f_bfree.saturating_mul(block),
            available: stat.f_bavail.saturating_mul(block),
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn space(&self, _path: &str) -> io::Result<Space> {
        Err(io::Error::new(io::ErrorKind::Unsupported, crate::UNIX_ONLY))
    }
}
