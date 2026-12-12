//! `senvakara-agent query`: the exec fallback of ADR-044.
//!
//! When sshd refuses the `direct-streamlocal` channel, the desktop runs this
//! subcommand in one long-lived SSH exec and speaks the same frames on its
//! stdin and stdout. It is a dumb pipe: it connects to the socket as the
//! signed-in user (so the kernel applies the same group check) and copies
//! bytes both ways without reading them. Exit codes the desktop reads
//! (MON-SPIKE-02): 0 after the agent closed, 3 when the socket refused the
//! connection (the message names why: permission denied, no such file).

use std::path::Path;
use std::process::ExitCode;

/// Copies stdin to the agent's socket and the socket to stdout until the
/// agent closes it.
///
/// Blocking: returns when the agent ends the connection.
#[cfg(unix)]
pub fn relay(socket: &Path) -> ExitCode {
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::thread;

    let stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("query: cannot connect to {}: {error}", socket.display());
            return ExitCode::from(3);
        }
    };
    let mut to_agent = match stream.try_clone() {
        Ok(clone) => clone,
        Err(error) => {
            eprintln!("query: {error}");
            return ExitCode::from(1);
        }
    };
    // When the desktop closes stdin, the agent sees the end of the stream
    // and closes its side, which ends the loop below.
    let _ = thread::Builder::new().name("stdin".into()).spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut to_agent);
        let _ = to_agent.shutdown(Shutdown::Write);
    });
    let mut from_agent = &stream;
    let mut stdout = io::stdout().lock();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = match from_agent.read(&mut buf) {
            Ok(0) => return ExitCode::SUCCESS,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                eprintln!("query: reading from the agent failed: {error}");
                return ExitCode::from(1);
            }
        };
        // Flushed at once: a frame must not wait in a buffer.
        if stdout
            .write_all(&buf[..read])
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return ExitCode::SUCCESS;
        }
    }
}

#[cfg(not(unix))]
pub fn relay(socket: &Path) -> ExitCode {
    eprintln!(
        "query: cannot connect to {}: {}",
        socket.display(),
        crate::UNIX_ONLY
    );
    ExitCode::from(2)
}
