//! Single instance: the same named mutex as `crates/app/src/instance.rs` (`CreateMutexW`, session
//! namespace), plus what the real app lacks today: a named pipe on which the first instance
//! hears a second launch, so that launch can bring the hidden window back.

use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::CreateMutexW;

/// `MON04_INSTANCE_SUFFIX` gives test runs their own names, so a run that is still being torn
/// down does not make the next one a "second instance".
fn suffix() -> String {
    std::env::var("MON04_INSTANCE_SUFFIX").unwrap_or_default()
}

pub fn mutex_name() -> String {
    format!("Local\\Senvakara.Spike.Mon04{}", suffix())
}

pub fn pipe_name() -> String {
    format!(r"\\.\pipe\Senvakara.Spike.Mon04{}", suffix())
}

/// Held for the life of the process.
pub struct Guard(#[allow(dead_code)] pub HANDLE);

pub enum Refused {
    AlreadyRunning,
    Os(String),
}

pub fn acquire() -> Result<Guard, Refused> {
    // SAFETY: the name is a valid HSTRING for the duration of the call.
    let handle = unsafe { CreateMutexW(None, false, &HSTRING::from(mutex_name())) }
        .map_err(|e| Refused::Os(e.to_string()))?;
    // SAFETY: reads this thread's last error, set by CreateMutexW above.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // SAFETY: the handle was just returned and is not used again.
        unsafe {
            let _ = CloseHandle(handle);
        }
        return Err(Refused::AlreadyRunning);
    }
    Ok(Guard(handle))
}

/// Listen for messages from later launches on a thread. Each connection carries one short
/// text message; `on_message` gets it trimmed.
pub const STOP: &str = "__stop";

pub fn serve(on_message: impl Fn(String) + Send + 'static) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut first = true;
        loop {
            let mut open_mode = PIPE_ACCESS_INBOUND;
            if first {
                // Refuse to start if some other process already squats the name.
                open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
            }
            // SAFETY: plain call with a valid name; a null security descriptor gives the
            // default DACL (creator and SYSTEM full control, Everyone read only).
            let pipe = unsafe {
                CreateNamedPipeW(
                    &HSTRING::from(pipe_name()),
                    open_mode,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    0,
                    4096,
                    0,
                    None,
                )
            };
            if pipe.is_invalid() {
                crate::log::event(format!(
                    "pipe: CreateNamedPipeW failed: {:?}",
                    windows::core::Error::from_thread()
                ));
                return;
            }
            first = false;
            // SAFETY: `pipe` is a valid server handle; blocking connect.
            let connected = unsafe { ConnectNamedPipe(pipe, None) };
            if let Err(e) = connected {
                // ERROR_PIPE_CONNECTED: the client connected between create and connect.
                if e.code() != windows::Win32::Foundation::ERROR_PIPE_CONNECTED.to_hresult() {
                    // SAFETY: closing our own handle once.
                    unsafe {
                        let _ = CloseHandle(pipe);
                    }
                    continue;
                }
            }
            // SAFETY: the handle is owned from here on by the File, which closes it.
            let file = unsafe { std::fs::File::from_raw_handle(pipe.0) };
            let mut text = String::new();
            let _ = file.take(4096).read_to_string(&mut text);
            let text = text.trim().to_string();
            if text == STOP {
                crate::log::event("pipe: stop received, listener thread ends");
                return;
            }
            on_message(text);
        }
    })
}

/// Ends the listener started by [`serve`] in this process: it is blocked in ConnectNamedPipe,
/// so connect to it once with the stop word, then join it.
pub fn stop(listener: std::thread::JoinHandle<()>) -> String {
    let sent = send(STOP);
    let joined = listener.join().is_ok();
    format!("stop sent={sent:?} joined={joined}")
}

/// Hand `message` to the running instance.
pub fn send(message: &str) -> std::io::Result<()> {
    let mut last = std::io::Error::other("no attempt");
    for _ in 0..30 {
        match std::fs::OpenOptions::new().write(true).open(pipe_name()) {
            Ok(mut pipe) => return pipe.write_all(message.as_bytes()),
            Err(e) => {
                last = e;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
    Err(last)
}
