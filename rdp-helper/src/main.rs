//! `senvakara-rdp`: the RDP client of Senvakara, run as a child process.
//!
//! The app spawns one helper per job and talks to it over the child's stdin
//! and stdout only (no socket, no listener, no arguments, no environment):
//! length-prefixed frames described in [`ipc`]. A helper does exactly one job,
//! a probe or a session, then exits. It exits too when stdin closes, after a
//! graceful RDP shutdown attempt, so it never keeps a session alive on its own.
//!
//! Secrets: the password arrives in its own stdin message and is never logged.
//! No `tracing` or `log` subscriber is installed, so IronRDP's own logging goes
//! nowhere. stderr carries only short fixed lines without any data.

mod connect;
mod input_path;
mod ipc;
mod keymap;
mod limits;
mod session;
mod tls;

use std::io;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use ipc::{Command, EndCode};

/// Commands buffered between the stdin thread and the session.
const COMMAND_QUEUE: usize = 256;
/// Messages buffered for stdout.
const OUT_QUEUE: usize = 16;

fn main() -> ExitCode {
    // A panic message could quote data; print a fixed line instead.
    std::panic::set_hook(Box::new(|_| eprintln!("senvakara-rdp: internal error")));
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            eprintln!("senvakara-rdp: could not start");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(run());
    // The stdin thread may still be blocked in a read; do not wait for it.
    runtime.shutdown_background();
    ExitCode::SUCCESS
}

async fn run() {
    let (command_tx, mut commands) = mpsc::channel(COMMAND_QUEUE);
    spawn_stdin(command_tx);
    let (out, writer) = Outbox::start();
    serve(&mut commands, &out).await;
    // Let the last message reach the app, then exit.
    drop(out);
    let _ = timeout(limits::WRITE, writer).await;
}

/// Does the one job the first message asks for.
async fn serve(commands: &mut mpsc::Receiver<Command>, out: &Outbox) {
    let mut visible = true;
    match commands.recv().await {
        None | Some(Command::Close) => {}
        Some(Command::Probe { host, port }) => {
            let message =
                match until_closed(connect::probe(&host, port), commands, &mut visible).await {
                    Some(Ok(cert)) => ipc::cert_message(&cert),
                    Some(Err(code)) => ipc::ended_message(code),
                    None => ipc::ended_message(EndCode::Closed),
                };
            out.send(message).await;
        }
        Some(Command::Connect(request)) => {
            // The password must be the very next message.
            let password = match commands.recv().await {
                Some(Command::Password(password)) => password,
                None | Some(Command::Close) => return,
                Some(_) => {
                    out.send(ipc::ended_message(EndCode::Protocol)).await;
                    return;
                }
            };
            let connecting = connect::connect(&request, password);
            let code = match until_closed(connecting, commands, &mut visible).await {
                Some(Ok(established)) => session::run(established, commands, out, visible).await,
                Some(Err(code)) => code,
                None => EndCode::Closed,
            };
            out.send(ipc::ended_message(code)).await;
        }
        Some(_) => {
            out.send(ipc::ended_message(EndCode::Protocol)).await;
        }
    }
}

/// Runs `job` until it finishes, or returns `None` when the app sends Close
/// or stdin closes first (dropping `job` closes its connection). Visibility
/// changes are remembered; input sent before the session exists is dropped.
async fn until_closed<T>(
    job: impl std::future::Future<Output = T>,
    commands: &mut mpsc::Receiver<Command>,
    visible: &mut bool,
) -> Option<T> {
    tokio::pin!(job);
    loop {
        tokio::select! {
            result = &mut job => return Some(result),
            command = commands.recv() => match command {
                None | Some(Command::Close) => return None,
                Some(Command::Visible(now)) => *visible = now,
                Some(_) => {}
            },
        }
    }
}

/// Reads frames from stdin on a plain thread and queues the commands. A
/// malformed frame ends the stream as if stdin had closed.
fn spawn_stdin(commands: mpsc::Sender<Command>) {
    std::thread::spawn(move || {
        let stdin = io::stdin();
        let mut input = stdin.lock();
        loop {
            let command = match ipc::read_frame(&mut input) {
                Ok(Some((tag, payload))) => ipc::decode_command(tag, payload),
                Ok(None) => return,
                Err(error) => Err(error),
            };
            match command {
                Ok(command) => {
                    if commands.blocking_send(command).is_err() {
                        return;
                    }
                }
                Err(_) => {
                    eprintln!("senvakara-rdp: refused a malformed message");
                    return;
                }
            }
        }
    });
}

/// One message for stdout.
struct Outgoing {
    bytes: Vec<u8>,
    frame: bool,
}

/// The way to stdout: one writer task, each write limited to
/// [`limits::WRITE`]. When a write fails or times out the writer stops and
/// every later send reports that the app is gone.
#[derive(Clone)]
pub struct Outbox {
    tx: mpsc::Sender<Outgoing>,
    frame_busy: Arc<AtomicBool>,
}

impl Outbox {
    fn start() -> (Self, JoinHandle<()>) {
        let (tx, rx) = mpsc::channel(OUT_QUEUE);
        let frame_busy = Arc::new(AtomicBool::new(false));
        let writer = tokio::spawn(write_stdout(rx, frame_busy.clone()));
        (Self { tx, frame_busy }, writer)
    }

    /// Queues a message; false when the app no longer reads.
    pub async fn send(&self, bytes: Vec<u8>) -> bool {
        self.tx
            .send(Outgoing {
                bytes,
                frame: false,
            })
            .await
            .is_ok()
    }

    /// Whether the previous frame has been written.
    pub fn frame_ready(&self) -> bool {
        !self.frame_busy.load(Ordering::Acquire)
    }

    /// Queues a frame; [`Self::frame_ready`] is false until it is written.
    pub async fn send_frame(&self, bytes: Vec<u8>) -> bool {
        self.frame_busy.store(true, Ordering::Release);
        let sent = self.tx.send(Outgoing { bytes, frame: true }).await.is_ok();
        if !sent {
            self.frame_busy.store(false, Ordering::Release);
        }
        sent
    }
}

async fn write_stdout(mut queue: mpsc::Receiver<Outgoing>, frame_busy: Arc<AtomicBool>) {
    let mut stdout = tokio::io::stdout();
    while let Some(item) = queue.recv().await {
        let write = async {
            stdout.write_all(&item.bytes).await?;
            stdout.flush().await
        };
        let written = matches!(timeout(limits::WRITE, write).await, Ok(Ok(())));
        if item.frame {
            frame_busy.store(false, Ordering::Release);
        }
        if !written {
            eprintln!("senvakara-rdp: stdout write failed");
            return;
        }
    }
}
