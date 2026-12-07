//! Ties every helper to the life of the Senvakara process.
//!
//! The watchdog and the helper's own exit on stdin EOF stop a helper while
//! Senvakara runs. When Senvakara is killed or crashes hard, neither may get
//! the chance, so every helper is also put into one process-wide Windows job
//! object that kills its processes when its last handle closes. Senvakara
//! holds the only handle and never closes it, so Windows closes it, and kills
//! the helpers, when the Senvakara process ends for any reason.

use std::process::Child;

/// Put a freshly started helper into the process-wide job. Failing to do so
/// is logged and otherwise ignored: the watchdog and stdin EOF still stop
/// the helper, so the spawn goes on.
#[cfg(windows)]
pub(super) fn adopt(child: &Child) {
    use crate::logging;
    use std::sync::OnceLock;

    // Created on first use and never dropped: a static is not dropped at
    // exit, so the handle stays open until the process itself ends.
    static JOB: OnceLock<Option<Job>> = OnceLock::new();
    let job = JOB.get_or_init(|| match Job::kill_on_close() {
        Ok(job) => Some(job),
        Err(code) => {
            logging::warn(&format!(
                "remote desktop helper: cannot create the job object (error {code})"
            ));
            None
        }
    });
    // The helper runs for a moment before it is assigned. If Senvakara dies
    // in that moment the helper is not in the job, but its stdin closes with
    // Senvakara and it exits on EOF; the job is the second line of defence.
    //
    // When Senvakara itself runs inside a job (a terminal, a launcher, a
    // test runner), the helper inherits that job and this one nests below
    // it, which Windows supports since Windows 8. Should the outer job
    // refuse, the assignment fails and is logged like any other failure.
    if let Some(job) = job {
        if let Err(code) = job.assign(child) {
            logging::warn(&format!(
                "remote desktop helper: cannot add it to the job object (error {code})"
            ));
        }
    }
}

/// Other platforms have no job objects; the app only ships for Windows.
#[cfg(not(windows))]
pub(super) fn adopt(_child: &Child) {}

/// A job object whose processes are killed when its last handle closes.
#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a job handle is a kernel handle, valid on any thread. It is only
// passed to `AssignProcessToJobObject`, which Windows synchronises, and it is
// closed once, by `Drop`, when no other reference to the `Job` remains.
#[cfg(windows)]
unsafe impl Send for Job {}
// SAFETY: as for `Send`; `&Job` only allows assigning processes.
#[cfg(windows)]
unsafe impl Sync for Job {}

#[cfg(windows)]
impl Job {
    /// A new unnamed job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Fails
    /// with the Windows error code.
    fn kill_on_close() -> Result<Job, i32> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        // SAFETY: null attributes give the default security descriptor and a
        // handle that child processes do not inherit, which is what makes
        // this process hold the only handle; a null name makes the job
        // unnamed, so no other process can open it.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(last_error());
        }
        // Owned from here, so an error below closes the handle.
        let job = Job(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        // SAFETY: `job.0` is a valid job handle; the pointer is to a live
        // structure of the class's type and exactly `size` bytes long, and
        // Windows only reads it during the call.
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                size,
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(job)
    }

    /// Add `child` to the job. Fails with the Windows error code.
    fn assign(&self, child: &Child) -> Result<(), i32> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

        // SAFETY: `self.0` is a valid job handle for the life of `self`, and
        // the process handle is owned by `child`, borrowed for the call, so
        // it stays open (it is only closed when the `Child` is dropped).
        let ok = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this `Job` and closed exactly once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// The calling thread's last Windows error code.
#[cfg(windows)]
fn last_error() -> i32 {
    std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or_default()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    /// Kills the child however the test ends, so no `ping` is left behind.
    struct Killed(Child);

    impl Drop for Killed {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn closing_the_job_kills_the_process_in_it() {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let job = Job::kill_on_close().unwrap();
        // `ping` itself, not `cmd /c ping`: a grandchild would outlive the
        // check, and the exit seen would not be the one being tested.
        let mut child = Killed(
            Command::new("ping")
                .args(["-n", "30", "127.0.0.1"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .unwrap(),
        );
        job.assign(&child.0).unwrap();
        assert!(child.0.try_wait().unwrap().is_none(), "ping ended early");
        drop(job);
        let until = Instant::now() + Duration::from_secs(5);
        while child.0.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until, "the child outlived its job");
            thread::sleep(Duration::from_millis(20));
        }
    }
}
