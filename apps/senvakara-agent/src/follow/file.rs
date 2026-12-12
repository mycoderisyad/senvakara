//! Following a file by identity and offset, across rotation and
//! truncation.
//!
//! The position after the last whole line is `(device, inode, offset)`. A
//! poll reads what was appended and hands over whole lines only; a last
//! line without its newline waits for the next poll. When the path names
//! another file (rotation by rename), the old file is read to its end
//! through the handle still open, its last line taken even without a
//! newline, and the new file is read from its start. After a restart, a
//! saved file that is no longer at the path is looked for at `<path>.1`
//! (logrotate's first name). A file that shrank below the read offset, or
//! whose bytes before that offset changed, was truncated in place
//! (`copytruncate`) and is read again from its start.

use std::io;

use senvakara_monitor_core::logline::{LineSplitter, RawLine};
use serde::{Deserialize, Serialize};

/// Bytes read per call of the file.
const READ_BYTES: usize = 64 * 1024;

/// Bytes before the read offset compared at each poll, to notice a file
/// truncated and refilled past that offset between two polls.
const MARK_BYTES: usize = 64;

/// Device and inode on Unix; `(0, 0)` where the system has none.
pub type FileId = (u64, u64);

/// An open file, read at offsets.
pub trait LogFile: Send {
    fn id(&self) -> FileId;
    fn size(&self) -> io::Result<u64>;
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
}

/// Opens files by path; faked in tests.
pub trait LogFiles: Send + Sync {
    fn open(&self, path: &str) -> io::Result<Box<dyn LogFile>>;
}

/// The files of this system.
///
/// On Linux a path is opened without following a symbolic link in its last
/// part and without waiting (`O_NOFOLLOW | O_NONBLOCK`), and anything but a
/// regular file is refused before a byte is read. Whoever can write the
/// directory of a followed log could otherwise swap the log for a FIFO,
/// whose open blocks the follower for good, or for a link to a file only
/// this agent's groups may read.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemLogFiles;

struct SystemFile {
    file: std::fs::File,
    id: FileId,
}

/// Opens `path` for reading, refusing a symbolic link and never blocking.
#[cfg(target_os = "linux")]
fn open_plain(path: &str) -> io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;

    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    match rustix::fs::open(path, flags | OFlags::CLOEXEC, Mode::empty()) {
        Ok(fd) => Ok(std::fs::File::from(fd)),
        Err(Errno::LOOP) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a symbolic link; name the file it points to",
        )),
        Err(errno) => Err(errno.into()),
    }
}

#[cfg(not(target_os = "linux"))]
fn open_plain(path: &str) -> io::Result<std::fs::File> {
    std::fs::File::open(path)
}

impl LogFiles for SystemLogFiles {
    fn open(&self, path: &str) -> io::Result<Box<dyn LogFile>> {
        let file = open_plain(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        #[cfg(unix)]
        let id = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(not(unix))]
        let id = (0, 0);
        Ok(Box::new(SystemFile { file, id }))
    }
}

impl LogFile for SystemFile {
    fn id(&self) -> FileId {
        self.id
    }

    fn size(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            self.file.read_at(buf, offset)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt;
            self.file.seek_read(buf, offset)
        }
    }
}

/// Where a file follower stands: after the last whole line it handed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePosition {
    pub device: u64,
    pub inode: u64,
    pub offset: u64,
}

/// What a poll noticed besides lines.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PollNotes {
    pub rotated: bool,
    pub truncated: bool,
    /// The saved file was gone after a restart: its unread end is lost.
    pub lost: bool,
}

struct Open {
    file: Box<dyn LogFile>,
    /// Bytes given to the splitter.
    read: u64,
    /// Offset after the last whole line handed over.
    done: u64,
    /// The last bytes before `read`, as read.
    mark: Vec<u8>,
}

impl Open {
    /// Whether the file was truncated since the last read: it is shorter,
    /// or the bytes before the read offset are not those read.
    fn truncated(&self) -> io::Result<bool> {
        if self.file.size()? < self.read {
            return Ok(true);
        }
        if self.mark.is_empty() {
            return Ok(false);
        }
        let mut now = vec![0u8; self.mark.len()];
        let start = self.read - self.mark.len() as u64;
        let got = self.file.read_at(start, &mut now)?;
        Ok(now[..got] != self.mark[..])
    }
}

/// One followed file.
pub struct FileTail {
    path: String,
    current: Option<Open>,
    splitter: LineSplitter,
    resume: Option<FilePosition>,
}

impl FileTail {
    /// A follower of `path` that resumes at `saved`, or starts at the end
    /// of the file when nothing was saved.
    pub fn new(path: &str, saved: Option<FilePosition>) -> Self {
        Self {
            path: path.to_string(),
            current: None,
            splitter: LineSplitter::new(),
            resume: saved,
        }
    }

    /// The position after the last line handed over.
    pub fn position(&self) -> Option<FilePosition> {
        self.current.as_ref().map(|open| {
            let (device, inode) = open.file.id();
            FilePosition {
                device,
                inode,
                offset: open.done,
            }
        })
    }

    /// Reads what was appended, at most about `budget` bytes, and hands
    /// each whole line to `line`.
    ///
    /// Fails when the file cannot be opened the first time (the error
    /// kind says whether it is missing or not readable) or read.
    pub fn poll(
        &mut self,
        files: &dyn LogFiles,
        budget: u64,
        line: &mut dyn FnMut(RawLine),
    ) -> io::Result<PollNotes> {
        let mut notes = PollNotes::default();
        match self.current.take() {
            None => self.start(files, &mut notes, line)?,
            Some(open) => {
                self.current = Some(open);
                if let Ok(newer) = files.open(&self.path) {
                    let current = self.current.as_ref().map(|open| open.file.id());
                    if Some(newer.id()) != current {
                        self.finish_current(line)?;
                        notes.rotated = true;
                        self.switch_to(newer, 0);
                    }
                }
            }
        }
        let Some(open) = self.current.as_mut() else {
            return Ok(notes);
        };
        if open.truncated()? {
            notes.truncated = true;
            open.read = 0;
            open.done = 0;
            open.mark.clear();
            self.splitter = LineSplitter::new();
        }
        read_lines(open, &mut self.splitter, budget, line)?;
        Ok(notes)
    }

    /// Opens the path the first time, resuming at the saved position.
    fn start(
        &mut self,
        files: &dyn LogFiles,
        notes: &mut PollNotes,
        line: &mut dyn FnMut(RawLine),
    ) -> io::Result<()> {
        let file = files.open(&self.path)?;
        let id = file.id();
        let start = match self.resume.take() {
            None => file.size()?,
            Some(saved) if (saved.device, saved.inode) == id => {
                if saved.offset <= file.size()? {
                    saved.offset
                } else {
                    notes.truncated = true;
                    0
                }
            }
            Some(saved) => {
                let rotated = files
                    .open(&format!("{}.1", self.path))
                    .ok()
                    .filter(|old| old.id() == (saved.device, saved.inode));
                match rotated {
                    Some(old) => {
                        self.switch_to(old, saved.offset);
                        self.finish_current(line)?;
                        notes.rotated = true;
                    }
                    None => notes.lost = true,
                }
                0
            }
        };
        self.switch_to(file, start);
        Ok(())
    }

    fn switch_to(&mut self, file: Box<dyn LogFile>, offset: u64) {
        self.current = Some(Open {
            file,
            read: offset,
            done: offset,
            mark: Vec::new(),
        });
        self.splitter = LineSplitter::new();
    }

    /// Reads the current file to its end and hands over its last line
    /// even without a newline: a rotated file is complete.
    fn finish_current(&mut self, line: &mut dyn FnMut(RawLine)) -> io::Result<()> {
        let Some(mut open) = self.current.take() else {
            return Ok(());
        };
        let mut splitter = std::mem::take(&mut self.splitter);
        read_lines(&mut open, &mut splitter, u64::MAX, line)?;
        if let Some(last) = splitter.finish() {
            line(last);
        }
        Ok(())
    }
}

/// Reads from `open.read` to the end of the file or past `budget` bytes,
/// handing over whole lines.
fn read_lines(
    open: &mut Open,
    splitter: &mut LineSplitter,
    budget: u64,
    line: &mut dyn FnMut(RawLine),
) -> io::Result<()> {
    let mut buf = vec![0u8; READ_BYTES];
    let mut taken = 0u64;
    while taken < budget {
        let read = open.file.read_at(open.read, &mut buf)?;
        if read == 0 {
            break;
        }
        open.read += read as u64;
        taken += read as u64;
        let keep = open
            .mark
            .len()
            .saturating_sub(MARK_BYTES.saturating_sub(read));
        open.mark.drain(..keep);
        open.mark
            .extend_from_slice(&buf[read.saturating_sub(MARK_BYTES)..read]);
        for raw in splitter.push(&buf[..read]) {
            open.done += raw.len;
            line(raw);
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::Duration;

    use rustix::fs::{FileType, Mode, CWD};

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sv-follow-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_fifo_at_a_followed_path_is_refused_at_once() {
        let path = scratch("fifo").join("app.log");
        rustix::fs::mknodat(CWD, &path, FileType::Fifo, Mode::from_raw_mode(0o600), 0).unwrap();
        let text = path.to_str().unwrap().to_string();
        let (sender, opened) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(SystemLogFiles.open(&text).is_ok());
        });
        let opened = opened.recv_timeout(Duration::from_secs(5));
        assert_eq!(opened, Ok(false), "the open of a FIFO blocked or passed");
    }

    #[test]
    fn a_symbolic_link_at_a_followed_path_is_refused() {
        let dir = scratch("link");
        let target = dir.join("readable-by-the-agent-only");
        std::fs::write(&target, "not a log\n").unwrap();
        let link = dir.join("app.log");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let refused = SystemLogFiles.open(link.to_str().unwrap()).err();
        assert_eq!(refused.map(|e| e.kind()), Some(io::ErrorKind::InvalidInput));
        assert!(SystemLogFiles.open(target.to_str().unwrap()).is_ok());
    }
}
