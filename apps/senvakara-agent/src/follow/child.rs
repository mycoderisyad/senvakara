//! Child processes whose output is read: `journalctl`. A program and its
//! arguments, never a shell. A log stream of the Docker gate is read the
//! same way ([`Running::read`]). A reader thread moves the output into a
//! bounded channel, so the caller can wait with a timeout, notice a cancel
//! and kill the child.

use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

/// Bytes per message of the reader thread.
const CHUNK_BYTES: usize = 64 * 1024;

/// Chunks the reader thread may hold before it waits: at most 512 KiB.
const CHANNEL_CHUNKS: usize = 8;

/// A started program: its standard output and a way to stop it.
pub struct Spawned {
    pub output: Box<dyn Read + Send>,
    pub stop: Box<dyn FnMut() + Send>,
}

/// Starts programs; faked in tests.
pub trait Spawn: Send + Sync {
    fn spawn(&self, program: &str, args: &[String]) -> io::Result<Spawned>;
}

/// Starts real processes, with standard input and error closed.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemSpawn;

impl Spawn for SystemSpawn {
    fn spawn(&self, program: &str, args: &[String]) -> io::Result<Spawned> {
        let mut child: Child = Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no standard output"))?;
        Ok(Spawned {
            output: Box::new(output),
            stop: Box::new(move || {
                let _ = child.kill();
                let _ = child.wait();
            }),
        })
    }
}

/// What waiting for output gave.
#[derive(Debug, PartialEq, Eq)]
pub enum Output {
    Bytes(Vec<u8>),
    /// Nothing within the wait.
    Quiet,
    /// The program closed its output (it ended).
    Ended,
}

/// A running program read through a thread.
pub struct Running {
    chunks: Receiver<Vec<u8>>,
    stop: Box<dyn FnMut() + Send>,
}

impl Running {
    pub fn start(spawn: &dyn Spawn, program: &str, args: &[String]) -> io::Result<Self> {
        Self::read(spawn.spawn(program, args)?)
    }

    /// Reads output that is already open: a stream from the Docker gate.
    pub fn read(spawned: Spawned) -> io::Result<Self> {
        let Spawned { mut output, stop } = spawned;
        let (sender, chunks) = mpsc::sync_channel(CHANNEL_CHUNKS);
        thread::Builder::new()
            .name("child-output".into())
            .spawn(move || {
                let mut buf = vec![0u8; CHUNK_BYTES];
                loop {
                    match output.read(&mut buf) {
                        Ok(0) => return,
                        Ok(read) => {
                            if sender.send(buf[..read].to_vec()).is_err() {
                                return;
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => return,
                    }
                }
            })?;
        Ok(Self { chunks, stop })
    }

    /// Waits up to `wait` for output.
    pub fn next(&self, wait: Duration) -> Output {
        match self.chunks.recv_timeout(wait) {
            Ok(bytes) => Output::Bytes(bytes),
            Err(RecvTimeoutError::Timeout) => Output::Quiet,
            Err(RecvTimeoutError::Disconnected) => Output::Ended,
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        (self.stop)();
    }
}
