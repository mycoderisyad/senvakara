//! The SFTP side of the fake host: folders and files in memory, recorded in
//! [`super::Seen`]. Reads can be slowed down and writes damaged through
//! [`Knobs`].

use super::{Knobs, Shared, HOME};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

/// The SFTP side: folders and files in memory.
pub(super) struct Disk {
    pub seen: Shared,
    pub knobs: Arc<Mutex<Knobs>>,
    /// Told on the first slowed read.
    pub hanging: Arc<Notify>,
    pub handles: HashMap<String, String>,
    pub listed: BTreeSet<String>,
    pub next: u32,
    pub read_once: bool,
}

pub(super) fn absolute(path: &str) -> String {
    let joined = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("{HOME}/{path}")
    };
    let parts: Vec<&str> = joined
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    format!("/{}", parts.join("/"))
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".into(),
        language_tag: "en-US".into(),
    }
}

fn attrs(dir: bool, size: u64) -> FileAttributes {
    FileAttributes {
        size: Some(size),
        permissions: Some(if dir { 0o040700 } else { 0o100700 }),
        ..FileAttributes::empty()
    }
}

impl Disk {
    fn is_dir(&self, path: &str) -> bool {
        ["/", "/home", HOME].contains(&path) || self.seen.lock().unwrap().dirs.contains(path)
    }

    fn stat(&self, id: u32, path: &str) -> Result<Attrs, StatusCode> {
        let path = absolute(path);
        if self.is_dir(&path) {
            return Ok(Attrs {
                id,
                attrs: attrs(true, 0),
            });
        }
        let seen = self.seen.lock().unwrap();
        let file = seen.files.get(&path).ok_or(StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: attrs(false, file.len() as u64),
        })
    }

    fn handle(&mut self, id: u32, path: String) -> Handle {
        self.next += 1;
        let handle = format!("h{}", self.next);
        self.handles.insert(handle.clone(), path);
        Handle { id, handle }
    }
}

impl russh_sftp::server::Handler for Disk {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        Ok(Name {
            id,
            files: vec![File::dummy(absolute(&path))],
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        Disk::stat(self, id, &path)
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        Disk::stat(self, id, &path)
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _: FileAttributes,
    ) -> Result<Status, Self::Error> {
        self.seen.lock().unwrap().dirs.insert(absolute(&path));
        Ok(ok(id))
    }

    async fn setstat(
        &mut self,
        id: u32,
        _: String,
        _: FileAttributes,
    ) -> Result<Status, Self::Error> {
        Ok(ok(id))
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let path = absolute(&filename);
        {
            let mut seen = self.seen.lock().unwrap();
            let exists = seen.files.contains_key(&path);
            if exists && flags.contains(OpenFlags::EXCLUDE) {
                return Err(StatusCode::Failure);
            }
            if !exists && !flags.contains(OpenFlags::CREATE) && flags.contains(OpenFlags::READ) {
                return Err(StatusCode::NoSuchFile);
            }
            if exists && flags.contains(OpenFlags::TRUNCATE) {
                seen.files.insert(path.clone(), Vec::new());
            }
            if !exists {
                seen.files.insert(path.clone(), Vec::new());
                seen.uploads.push(path.clone());
            }
        }
        Ok(self.handle(id, path))
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let path = self.handles.get(&handle).ok_or(StatusCode::Failure)?;
        let corrupt = self.knobs.lock().unwrap().corrupt_writes;
        let mut seen = self.seen.lock().unwrap();
        let file = seen.files.get_mut(path).ok_or(StatusCode::NoSuchFile)?;
        let end = offset as usize + data.len();
        if file.len() < end {
            file.resize(end, 0);
        }
        file[offset as usize..end].copy_from_slice(&data);
        if corrupt {
            for b in &mut file[offset as usize..end] {
                *b ^= 0xff;
            }
        }
        Ok(ok(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let delay = self.knobs.lock().unwrap().read_delay;
        if let Some(delay) = delay {
            if !std::mem::replace(&mut self.read_once, true) {
                self.hanging.notify_one();
            }
            tokio::time::sleep(delay).await;
        }
        let path = self.handles.get(&handle).ok_or(StatusCode::Failure)?;
        let seen = self.seen.lock().unwrap();
        let file = seen.files.get(path).ok_or(StatusCode::NoSuchFile)?;
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if start >= file.len() {
            return Err(StatusCode::Eof);
        }
        let end = file.len().min(start + len as usize);
        Ok(Data {
            id,
            data: file[start..end].to_vec(),
        })
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, Self::Error> {
        let mut seen = self.seen.lock().unwrap();
        let bytes = seen
            .files
            .remove(&absolute(&oldpath))
            .ok_or(StatusCode::NoSuchFile)?;
        seen.files.insert(absolute(&newpath), bytes);
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
        if let Some(path) = self.handles.remove(&handle) {
            let mut seen = self.seen.lock().unwrap();
            if let Some(text) = seen.files.get(&path).cloned() {
                seen.written.insert(path, text);
            }
        }
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        let path = absolute(&path);
        if !self.is_dir(&path) {
            return Err(StatusCode::NoSuchFile);
        }
        Ok(self.handle(id, path))
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, Self::Error> {
        let dir = self
            .handles
            .get(&handle)
            .ok_or(StatusCode::Failure)?
            .clone();
        if !self.listed.insert(handle) {
            return Err(StatusCode::Eof);
        }
        let prefix = format!("{dir}/");
        let seen = self.seen.lock().unwrap();
        let child = |path: &String| {
            path.strip_prefix(&prefix)
                .filter(|n| !n.is_empty() && !n.contains('/'))
                .map(str::to_string)
        };
        let mut files: Vec<File> = seen
            .dirs
            .iter()
            .filter_map(|p| child(p).map(|n| File::new(n, attrs(true, 0))))
            .collect();
        files.extend(seen.files.iter().filter_map(|(p, bytes)| {
            child(p).map(|n| File::new(n, attrs(false, bytes.len() as u64)))
        }));
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        Ok(Name { id, files })
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        let removed = self.seen.lock().unwrap().files.remove(&absolute(&filename));
        removed.map(|_| ok(id)).ok_or(StatusCode::NoSuchFile)
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        self.seen.lock().unwrap().dirs.remove(&absolute(&path));
        Ok(ok(id))
    }
}
