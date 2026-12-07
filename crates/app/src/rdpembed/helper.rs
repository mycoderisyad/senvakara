//! Finding and starting `senvakara-rdp.exe`, and making sure it stops.
//!
//! The helper is started as executable plus no arguments, with stdin and
//! stdout piped and stderr discarded, no extra environment and no console
//! window. Every started helper is owned by a watchdog thread that kills it
//! when its job is over, when it misses its deadline, or when everything that
//! could stop it is gone, so no error path leaves a helper running. On
//! Windows every helper is also in a job object that ends it when the
//! Senvakara process ends, even when Senvakara is killed.

mod job;

use super::RdpEnd;
use crate::logging;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// File name of the helper, expected next to the Senvakara executable.
pub const HELPER_EXE: &str = if cfg!(windows) {
    "senvakara-rdp.exe"
} else {
    "senvakara-rdp"
};

/// How often the watchdog looks whether a stopping helper has exited.
const POLL: Duration = Duration::from_millis(20);

/// Where the helper is looked for: next to the running executable, then, in
/// debug builds only, the helper's own build folders in this checkout.
fn candidates(exe_dir: Option<&Path>, dev_target: Option<&Path>) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = exe_dir
        .map(|dir| dir.join(HELPER_EXE))
        .into_iter()
        .collect();
    if let Some(target) = dev_target {
        for profile in ["debug", "release"] {
            paths.push(target.join(profile).join(HELPER_EXE));
        }
    }
    paths
}

/// The helper to start. Fails with [`RdpEnd::HelperMissing`] when it is in
/// none of the places it is looked for.
pub fn locate_helper() -> Result<PathBuf, RdpEnd> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    // A development build also finds the helper built in `rdp-helper/`;
    // a release build never looks outside its own folder.
    let dev_target = cfg!(debug_assertions).then(|| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("rdp-helper")
            .join("target")
    });
    candidates(exe_dir.as_deref(), dev_target.as_deref())
        .into_iter()
        .find(|path| path.is_file())
        .ok_or(RdpEnd::HelperMissing)
}

/// What the reader and the watchdog of one helper share.
#[derive(Default)]
pub(super) struct Watch {
    /// The job reached the point where its deadline no longer applies (a
    /// session is connected).
    pub ready: AtomicBool,
    /// The watchdog killed the helper because the deadline passed first.
    pub timed_out: AtomicBool,
}

/// Asks the watchdog to stop the helper: wait up to the given grace for it
/// to exit by itself, then kill it. The first request wins.
#[derive(Clone)]
pub(super) struct Stopper(Sender<Duration>);

impl Stopper {
    pub fn stop(&self, grace: Duration) {
        // The watchdog may be gone already: the helper is then stopped.
        let _ = self.0.send(grace);
    }
}

/// A started helper.
pub(super) struct Helper {
    pub stdin: ChildStdin,
    pub stdout: BufReader<ChildStdout>,
    pub stop: Stopper,
    pub watch: Arc<Watch>,
}

/// Kills and reaps the child when dropped, whatever path led there.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        // Fails harmlessly when the helper has exited already.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Start the helper at `path`. Unless [`Watch::ready`] is set before
/// `deadline`, the watchdog kills it then and sets [`Watch::timed_out`].
pub(super) fn spawn(path: &Path, deadline: Duration) -> Result<Helper, RdpEnd> {
    let mut command = Command::new(path);
    // No arguments and no extra environment: nothing secret is in either.
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|error| {
        logging::warn(&format!("remote desktop helper: cannot start: {error}"));
        if error.kind() == std::io::ErrorKind::NotFound {
            RdpEnd::HelperMissing
        } else {
            RdpEnd::HelperFailed
        }
    })?;
    job::adopt(&child);
    let pipes = (child.stdin.take(), child.stdout.take());
    let child = Reaped(child);
    let (Some(stdin), Some(stdout)) = pipes else {
        return Err(RdpEnd::HelperFailed);
    };
    let (stop, requests) = mpsc::channel();
    let watch = Arc::new(Watch::default());
    let shared = watch.clone();
    // If the thread cannot start, the closure is dropped and `Reaped` kills
    // the helper.
    thread::Builder::new()
        .name("rdp-helper-watch".into())
        .spawn(move || watchdog(child, requests, deadline, &shared))
        .map_err(|_| RdpEnd::HelperFailed)?;
    Ok(Helper {
        stdin,
        stdout: BufReader::with_capacity(64 * 1024, stdout),
        stop: Stopper(stop),
        watch,
    })
}

fn watchdog(mut child: Reaped, requests: Receiver<Duration>, deadline: Duration, watch: &Watch) {
    let grace = match requests.recv_timeout(deadline) {
        Ok(grace) => grace,
        Err(RecvTimeoutError::Timeout) if watch.ready.load(Ordering::Acquire) => {
            // Connected in time: wait for the stop request. When everything
            // that could send one is gone, stop at once.
            requests.recv().unwrap_or(Duration::ZERO)
        }
        Err(RecvTimeoutError::Timeout) => {
            watch.timed_out.store(true, Ordering::Release);
            Duration::ZERO
        }
        Err(RecvTimeoutError::Disconnected) => Duration::ZERO,
    };
    let until = Instant::now() + grace;
    while Instant::now() < until {
        match child.0.try_wait() {
            Ok(None) => thread::sleep(POLL),
            Ok(Some(_)) | Err(_) => break,
        }
    }
    // Dropping `child` kills the helper if it is still running.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_next_to_the_executable_comes_first() {
        let exe = Path::new("C:/Program Files/Senvakara");
        let dev = Path::new("D:/src/rdp-helper/target");
        assert_eq!(
            candidates(Some(exe), Some(dev)),
            vec![
                exe.join(HELPER_EXE),
                dev.join("debug").join(HELPER_EXE),
                dev.join("release").join(HELPER_EXE),
            ]
        );
        // A release build passes no development folder.
        assert_eq!(candidates(Some(exe), None), vec![exe.join(HELPER_EXE)]);
        assert!(candidates(None, None).is_empty());
    }

    #[test]
    fn a_missing_helper_says_so_in_a_sentence() {
        let missing = Path::new("Z:/no/such/folder").join(HELPER_EXE);
        let error = spawn(&missing, Duration::from_secs(1)).err().unwrap();
        assert_eq!(error, RdpEnd::HelperMissing);
        assert!(error.message().contains(HELPER_EXE));
    }
}
