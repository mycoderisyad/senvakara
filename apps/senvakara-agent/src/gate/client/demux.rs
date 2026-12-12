//! Container log streams as Docker sends them (Engine API, "Stream
//! format"): without a TTY, frames of an 8-byte header `[stream, 0, 0, 0,
//! size as u32 big-endian]` and the payload; with a TTY, the raw bytes.
//! Docker before API 1.42 labels both `application/vnd.docker.raw-stream`,
//! so the first eight bytes decide unless the content type already says
//! the stream is multiplexed. The payloads of stdout and stderr are given
//! one after the other; with `timestamps=1` each Docker log message is one
//! frame, so lines of the two streams do not mix.

use std::io::{self, Read};

/// Content type of a multiplexed stream (API 1.42 and later).
pub(super) const MULTIPLEXED: &str = "application/vnd.docker.multiplexed-stream";

/// Largest frame accepted. Docker splits long log messages into parts of
/// 16 KiB, so a larger frame means the stream is not what it claims.
pub(super) const MAX_FRAME: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Detect,
    Multiplexed,
    Raw,
}

/// A log stream with Docker's frame headers taken out.
pub(super) struct Demux<R: Read> {
    inner: R,
    mode: Mode,
    /// Payload bytes left in the current frame.
    left: usize,
    /// Bytes read while detecting that belong to a raw stream.
    pending: Vec<u8>,
}

impl<R: Read> Demux<R> {
    /// `multiplexed` when the content type says so; otherwise the first
    /// bytes decide.
    pub(super) fn new(inner: R, multiplexed: bool) -> Self {
        Self {
            inner,
            mode: if multiplexed {
                Mode::Multiplexed
            } else {
                Mode::Detect
            },
            left: 0,
            pending: Vec::new(),
        }
    }

    /// Reads up to `buf.len()` bytes, fewer only at the end of the stream.
    fn fill(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut got = 0;
        while got < buf.len() {
            match self.inner.read(&mut buf[got..]) {
                Ok(0) => break,
                Ok(read) => got += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(got)
    }

    /// Reads the next frame header; false at a clean end of the stream.
    fn next_frame(&mut self) -> io::Result<bool> {
        let mut header = [0u8; 8];
        match self.fill(&mut header)? {
            0 => return Ok(false),
            8 => {}
            _ => return Err(io::ErrorKind::UnexpectedEof.into()),
        }
        if !is_header(&header) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a log frame header is malformed",
            ));
        }
        let size = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if size > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a log frame is larger than 1 MiB",
            ));
        }
        self.left = size;
        Ok(true)
    }
}

fn is_header(bytes: &[u8; 8]) -> bool {
    bytes[0] <= 2 && bytes[1..4] == [0, 0, 0]
}

impl<R: Read> Read for Demux<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.mode == Mode::Detect {
            let mut first = [0u8; 8];
            let got = self.fill(&mut first)?;
            if got == 8 && is_header(&first) {
                self.mode = Mode::Multiplexed;
                let size = u32::from_be_bytes([first[4], first[5], first[6], first[7]]) as usize;
                if size > MAX_FRAME {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "a log frame is larger than 1 MiB",
                    ));
                }
                self.left = size;
            } else {
                self.mode = Mode::Raw;
                self.pending = first[..got].to_vec();
            }
        }
        match self.mode {
            Mode::Raw => {
                if !self.pending.is_empty() {
                    let take = self.pending.len().min(buf.len());
                    buf[..take].copy_from_slice(&self.pending[..take]);
                    self.pending.drain(..take);
                    return Ok(take);
                }
                self.inner.read(buf)
            }
            _ => {
                while self.left == 0 {
                    if !self.next_frame()? {
                        return Ok(0);
                    }
                }
                let want = buf.len().min(self.left);
                let read = self.inner.read(&mut buf[..want])?;
                if read == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                self.left -= read;
                Ok(read)
            }
        }
    }
}
