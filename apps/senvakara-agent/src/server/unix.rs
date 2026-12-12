//! The Unix socket listener (ADR-044): `/run/senvakara/agent.sock`, mode
//! 0660, in the directory the systemd unit creates (`RuntimeDirectory`,
//! 0750). Only root and the socket's group may connect; the kernel checks
//! that for the `direct-streamlocal` channel and the `query` relay alike.

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::net::Shutdown;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use senvakara_monitor_core::protocol::{ErrorCode, ErrorReply, CONNECTION_ID};

use super::{serve_connection, Outcome, Responder};
use crate::log;

/// A connection that sends nothing for this long is presumed dead; the
/// desktop pings after 15 s of silence (MON-SPIKE-02).
const IDLE: Duration = Duration::from_secs(60);

/// A write blocked this long means the desktop stopped reading; the stream
/// is given up instead of holding a thread.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

const CONNECTION_STACK: usize = 256 * 1024;

/// Creates the listening socket at `path` with mode 0660.
///
/// The socket is bound under a temporary name, given its mode, then renamed
/// over `path`, so it never answers under its real name with a looser mode.
/// A stale socket left by a crash is replaced. Fails when another agent
/// answers on `path` or when `path` is something other than a socket.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.file_type().is_socket() {
            let what = format!("{} exists and is not a socket", path.display());
            return Err(io::Error::new(ErrorKind::AlreadyExists, what));
        }
        if UnixStream::connect(path).is_ok() {
            let what = format!("another agent answers on {}", path.display());
            return Err(io::Error::new(ErrorKind::AddrInUse, what));
        }
    }
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(ErrorKind::InvalidInput, "the socket path has no file name")
    })?;
    let staging = path.with_file_name(format!(
        ".{}.{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let _ = fs::remove_file(&staging);
    let listener = UnixListener::bind(&staging)?;
    let placed = fs::set_permissions(&staging, fs::Permissions::from_mode(0o660))
        .and_then(|()| fs::rename(&staging, path));
    if let Err(error) = placed {
        let _ = fs::remove_file(&staging);
        return Err(error);
    }
    Ok(listener)
}

/// Accepts connections forever, each on its own thread, at most
/// `max_connections` at once; one more is answered with ERROR busy and
/// closed.
///
/// Blocking: this is the main loop of the agent and of the hub service.
pub fn serve<A: Responder>(
    listener: UnixListener,
    ctx: Arc<A>,
    max_connections: usize,
) -> io::Result<()> {
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                log(format_args!("accept failed: {error}"));
                continue;
            }
        };
        if active.load(Ordering::SeqCst) >= max_connections {
            turn_away(&stream, max_connections);
            continue;
        }
        active.fetch_add(1, Ordering::SeqCst);
        let (ctx, active_here) = (Arc::clone(&ctx), Arc::clone(&active));
        let spawned = thread::Builder::new()
            .name("connection".into())
            .stack_size(CONNECTION_STACK)
            .spawn(move || {
                match run_connection(stream, ctx) {
                    Outcome::Closed | Outcome::Mismatch => {}
                    other => log(format_args!("connection ended: {other:?}")),
                }
                active_here.fetch_sub(1, Ordering::SeqCst);
            });
        if let Err(error) = spawned {
            active.fetch_sub(1, Ordering::SeqCst);
            log(format_args!("cannot start a connection thread: {error}"));
        }
    }
    Ok(())
}

fn turn_away(stream: &UnixStream, max_connections: usize) {
    let reply = ErrorReply::new(
        ErrorCode::Busy,
        format!("at most {max_connections} connections are served"),
    );
    if let Ok(bytes) = reply.to_frame(CONNECTION_ID).encode() {
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        let mut writer = stream;
        let _ = writer.write_all(&bytes);
    }
}

fn run_connection<A: Responder>(stream: UnixStream, ctx: Arc<A>) -> Outcome {
    let prepared = stream
        .set_read_timeout(Some(IDLE))
        .and_then(|()| stream.set_write_timeout(Some(SEND_TIMEOUT)))
        .and_then(|()| stream.try_clone());
    let writer = match prepared {
        Ok(writer) => writer,
        Err(error) => return Outcome::Io(error.to_string()),
    };
    let outcome = serve_connection(&stream, writer, ctx);
    // Unblocks request threads still writing to a peer that is gone.
    let _ = stream.shutdown(Shutdown::Both);
    outcome
}
