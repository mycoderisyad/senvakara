//! `--hidden-desktop`: start this program again on its own Windows desktop object, so a window
//! it shows can never become the foreground window of the person at the machine. The tray and
//! toasts belong to the user's desktop and are not expected to work from there.

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS};
use windows::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, TerminateProcess, WaitForSingleObject,
    PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
};

use crate::log::{event, foreground_pid};

const NAME: &str = "SenvakaraSpikeMon04";

pub fn run_child(args: &[String]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let fg_before = foreground_pid();
    // GENERIC_ALL on the new desktop object.
    // SAFETY: valid name; no device or mode; default security.
    let desk = unsafe {
        CreateDesktopW(&HSTRING::from(NAME), None, None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None)
    }
    .map_err(|e| format!("CreateDesktopW: {e}"))?;
    let mut desktop_name: Vec<u16> = NAME.encode_utf16().chain(std::iter::once(0)).collect();
    let mut cmd: Vec<u16> = format!("\"{}\" {}", exe.display(), args.join(" "))
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop_name.as_mut_ptr()),
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    // SAFETY: the command line and desktop name buffers are writable and outlive the call.
    unsafe {
        CreateProcessW(
            None,
            Some(PWSTR(cmd.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            None,
            &si,
            &mut pi,
        )
    }
    .map_err(|e| format!("CreateProcessW: {e}"))?;
    event(format!(
        "hidden-desktop: started child pid={} on desktop {NAME}; foreground pid before={fg_before}",
        pi.dwProcessId
    ));
    // SAFETY: waits on and reads the child's own handle.
    let waited = unsafe { WaitForSingleObject(pi.hProcess, 60_000) };
    if waited == WAIT_TIMEOUT {
        // SAFETY: terminates only the child we started.
        unsafe {
            let _ = TerminateProcess(pi.hProcess, 1);
        }
        event("hidden-desktop: child did not end within 60 s, terminated");
    }
    let mut code = 0u32;
    // SAFETY: as above.
    unsafe {
        let _ = GetExitCodeProcess(pi.hProcess, &mut code);
        let _ = CloseHandle(pi.hProcess);
        let _ = CloseHandle(pi.hThread);
        let _ = CloseDesktop(desk);
    }
    event(format!(
        "hidden-desktop: child exit code={code}; foreground pid after={} (before={fg_before})",
        foreground_pid()
    ));
    Ok(())
}
