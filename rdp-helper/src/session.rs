//! The active session: server frames into one RGBA image, app input into RDP
//! input, and whole frames back to the app.
//!
//! No virtual channel is joined (no clipboard, drive, smart card or audio).
//! Input goes as fast-path only when the server advertised it, otherwise as
//! slow-path ([`crate::input_path`]); the choice is made again after every
//! reactivation.
//!
//! A frame goes to the app at most every [`limits::FRAME_INTERVAL`], only while
//! the app says the session is visible, only when the image changed, and never
//! while the previous frame is still being written. Auto-reconnect cookies are
//! dropped, a redirection ends the session, and the session never outlives the
//! app: a closed stdin ends it after a graceful shutdown attempt.

use ironrdp_connector::connection_activation::{
    ConnectionActivationSequence, ConnectionActivationState,
};
use ironrdp_connector::ConnectionResult;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_input::Database;
use ironrdp_pdu::{Action, WriteBuf};
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput};
use ironrdp_tokio::{single_sequence_step_read, FramedWrite, TokioFramed};
use tokio::sync::mpsc;
use tokio::time::{sleep_until, timeout, Instant};

use crate::connect::{Established, Stream};
use crate::input_path::{self, InputPath};
use crate::ipc::{self, Command, EndCode};
use crate::keymap::{self, Pointer};
use crate::limits;
use crate::Outbox;

/// Everything the loop changes between frames.
struct Session {
    stage: ActiveStage,
    image: DecodedImage,
    input: Database,
    /// Fast-path or slow-path, from the server's latest Input Capability Set.
    input_path: InputPath,
    pointer: Pointer,
    io_channel_id: u16,
    user_channel_id: u16,
    refresh_rect_support: bool,
    suppress_output_support: bool,
    /// Holds the user name but never the password.
    reactivation_config: ironrdp_connector::Config,
    /// The image changed since the last frame sent.
    dirty: bool,
    visible: bool,
    last_frame: Option<Instant>,
}

/// Runs the session until the server ends it, the app closes it or stdin
/// closes. Returns why it ended.
pub async fn run(
    established: Established,
    commands: &mut mpsc::Receiver<Command>,
    out: &Outbox,
    visible: bool,
) -> EndCode {
    let Established {
        mut framed,
        result,
        security,
        reactivation_config,
    } = established;
    let ConnectionResult {
        io_channel_id,
        user_channel_id,
        message_channel_id,
        share_id,
        static_channels,
        desktop_size,
        input_flags,
        enable_server_pointer,
        pointer_software_rendering,
        refresh_rect_support,
        suppress_output_support,
        compression_type,
        activation_factory,
        ..
    } = result;
    // The factory keeps a copy of the connection configuration, password
    // included; reactivation uses `reactivation_config` instead.
    drop(activation_factory);

    // connect() already checked the size against the limits.
    let image = DecodedImage::new(PixelFormat::RgbA32, desktop_size.width, desktop_size.height);
    let stage = ActiveStageBuilder {
        static_channels,
        user_channel_id,
        io_channel_id,
        message_channel_id,
        share_id,
        compression_type,
        enable_server_pointer,
        pointer_software_rendering,
    }
    .build();
    let mut session = Session {
        stage,
        image,
        input: Database::new(),
        input_path: InputPath::for_server(input_flags),
        pointer: Pointer::default(),
        io_channel_id,
        user_channel_id,
        refresh_rect_support,
        suppress_output_support,
        reactivation_config,
        dirty: true,
        visible,
        last_frame: None,
    };
    let connected = ipc::connected_message(desktop_size.width, desktop_size.height, security);
    if !out.send(connected).await {
        return session.shutdown(&mut framed).await;
    }

    loop {
        let frame_due = session.dirty && session.visible;
        let next_frame = session.next_frame_at();
        let step = tokio::select! {
            pdu = framed.read_pdu() => match pdu {
                Ok((action, frame)) => {
                    let received_at = framed.last_read_at();
                    session.server_frame(&mut framed, action, &frame, received_at).await
                }
                Err(error) => Err(crate::connect::io_end(&error, EndCode::Protocol)),
            },
            command = commands.recv() => match command {
                None | Some(Command::Close) => return session.shutdown(&mut framed).await,
                Some(command) => session.command(&mut framed, command).await,
            },
            () = sleep_until(next_frame), if frame_due => session.send_frame(out).await,
        };
        if let Err(code) = step {
            if code == EndCode::Closed {
                return session.shutdown(&mut framed).await;
            }
            return code;
        }
    }
}

impl Session {
    fn next_frame_at(&self) -> Instant {
        match self.last_frame {
            Some(last) => last + limits::FRAME_INTERVAL,
            None => Instant::now(),
        }
    }

    /// Sends the whole image when the previous frame was written; otherwise
    /// tries again one interval later.
    async fn send_frame(&mut self, out: &Outbox) -> Result<(), EndCode> {
        self.last_frame = Some(Instant::now());
        if !out.frame_ready() {
            return Ok(());
        }
        let message =
            ipc::frame_message(self.image.width(), self.image.height(), self.image.data())
                .ok_or(EndCode::Protocol)?;
        self.dirty = false;
        if out.send_frame(message).await {
            Ok(())
        } else {
            // The app no longer reads stdout.
            Err(EndCode::Closed)
        }
    }

    async fn command(
        &mut self,
        framed: &mut TokioFramed<Stream>,
        command: Command,
    ) -> Result<(), EndCode> {
        let operations = match command {
            Command::Key { keysym, down } => {
                keymap::key_operation(keysym, down).into_iter().collect()
            }
            Command::Pointer { x, y, mask } => {
                let (x, y) = self.clamp(x, y);
                self.pointer.update(x, y, mask)
            }
            Command::CtrlAltDel => keymap::ctrl_alt_del(),
            Command::ReleaseAll => {
                self.pointer.reset();
                let events = self.input.release_all();
                return self.send_input(framed, &events).await;
            }
            Command::Visible(visible) => {
                self.visible = visible;
                self.dirty |= visible;
                return Ok(());
            }
            // Probe, Connect and Password mean nothing in a running session.
            _ => return Ok(()),
        };
        let events = self.input.apply(operations);
        self.send_input(framed, &events).await
    }

    /// Keeps the pointer on the desktop.
    fn clamp(&self, x: u16, y: u16) -> (u16, u16) {
        (
            x.min(self.image.width().saturating_sub(1)),
            y.min(self.image.height().saturating_sub(1)),
        )
    }

    async fn send_input(
        &mut self,
        framed: &mut TokioFramed<Stream>,
        events: &[ironrdp_pdu::input::fast_path::FastPathInputEvent],
    ) -> Result<(), EndCode> {
        if events.is_empty() {
            return Ok(());
        }
        let outputs = input_path::encode(&mut self.stage, &mut self.image, self.input_path, events)
            .map_err(|_| EndCode::Protocol)?;
        self.outputs(framed, outputs).await
    }

    async fn server_frame(
        &mut self,
        framed: &mut TokioFramed<Stream>,
        action: Action,
        frame: &[u8],
        received_at: Option<ironrdp_connector::MonotonicInstant>,
    ) -> Result<(), EndCode> {
        let outputs = self
            .stage
            .process(&mut self.image, action, frame, received_at)
            .map_err(|_| EndCode::Protocol)?;
        self.outputs(framed, outputs).await?;
        if self.stage.take_bitmap_recovery_request() {
            let (width, height) = (self.image.width(), self.image.height());
            let frames = self
                .stage
                .request_full_redraw(
                    width,
                    height,
                    self.refresh_rect_support,
                    self.suppress_output_support,
                )
                .map_err(|_| EndCode::Protocol)?;
            for bytes in frames {
                write(framed, &bytes).await?;
            }
        }
        Ok(())
    }

    async fn outputs(
        &mut self,
        framed: &mut TokioFramed<Stream>,
        outputs: Vec<ActiveStageOutput>,
    ) -> Result<(), EndCode> {
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(bytes) => write(framed, &bytes).await?,
                ActiveStageOutput::GraphicsUpdate(_) => self.dirty = true,
                ActiveStageOutput::Terminate(_) => return Err(EndCode::ServerClosed),
                ActiveStageOutput::ServerRedirection(_) => return Err(EndCode::Redirect),
                ActiveStageOutput::DeactivateAll => self.reactivate(framed).await?,
                // Never kept: the helper does not reconnect on its own.
                ActiveStageOutput::AutoReconnectCookie(_) => {}
                // Pointer shapes are drawn into the image (software pointer);
                // the rest needs no answer from a desktop client.
                _ => {}
            }
        }
        Ok(())
    }

    /// The deactivation-reactivation sequence: the server may change the
    /// desktop size, which is checked against the limits before a new image.
    async fn reactivate(&mut self, framed: &mut TokioFramed<Stream>) -> Result<(), EndCode> {
        let mut sequence = ConnectionActivationSequence::new(
            self.reactivation_config.clone(),
            self.io_channel_id,
            self.user_channel_id,
        );
        let job = async {
            let mut buf = WriteBuf::new();
            loop {
                buf.clear();
                let written = single_sequence_step_read(framed, &mut sequence, &mut buf)
                    .await
                    .map_err(|_| EndCode::Protocol)?;
                if let Some(size) = written.size() {
                    write(framed, &buf[..size]).await?;
                }
                match sequence.connection_activation_state() {
                    ConnectionActivationState::Finalized {
                        desktop_size,
                        share_id,
                        input_flags,
                        static_channel_chunk_size,
                        enable_server_pointer,
                        pointer_software_rendering,
                        refresh_rect_support,
                        suppress_output_support,
                        ..
                    } => {
                        return Ok(Reactivated {
                            size: desktop_size,
                            share_id,
                            input_path: InputPath::for_server(input_flags),
                            chunk: static_channel_chunk_size,
                            server_pointer: enable_server_pointer,
                            software_pointer: pointer_software_rendering,
                            refresh: refresh_rect_support,
                            suppress: suppress_output_support,
                        })
                    }
                    ConnectionActivationState::Redirected { .. } => return Err(EndCode::Redirect),
                    _ => {}
                }
            }
        };
        let Reactivated {
            size,
            share_id,
            input_path,
            chunk,
            server_pointer,
            software_pointer,
            refresh,
            suppress,
        } = timeout(limits::FINALIZE, job)
            .await
            .map_err(|_| EndCode::Timeout)??;
        if !limits::desktop_fits(size.width, size.height) {
            return Err(EndCode::TooLarge);
        }
        let reactivated = self.stage.reactivate(
            self.io_channel_id,
            self.user_channel_id,
            share_id,
            server_pointer,
            software_pointer,
            chunk,
        );
        if !reactivated {
            return Err(EndCode::Protocol);
        }
        self.image = DecodedImage::new(PixelFormat::RgbA32, size.width, size.height);
        self.input_path = input_path;
        self.refresh_rect_support = refresh;
        self.suppress_output_support = suppress;
        self.dirty = true;
        Ok(())
    }

    /// Releases held keys and buttons and asks the server to end the session,
    /// waiting at most [`limits::SHUTDOWN`] for it to do so.
    async fn shutdown(&mut self, framed: &mut TokioFramed<Stream>) -> EndCode {
        let attempt = async {
            let events = self.input.release_all();
            if !events.is_empty() {
                let encoded =
                    input_path::encode(&mut self.stage, &mut self.image, self.input_path, &events);
                if let Ok(outputs) = encoded {
                    for output in outputs {
                        if let ActiveStageOutput::ResponseFrame(bytes) = output {
                            write(framed, &bytes).await?;
                        }
                    }
                }
            }
            let outputs = self
                .stage
                .graceful_shutdown()
                .map_err(|_| EndCode::Protocol)?;
            for output in outputs {
                if let ActiveStageOutput::ResponseFrame(bytes) = output {
                    write(framed, &bytes).await?;
                }
            }
            // Wait for the server to deny or accept: a denial is answered with
            // the disconnect ultimatum IronRDP produces, then the session ends.
            loop {
                let (action, frame) = framed.read_pdu().await.map_err(|_| EndCode::Closed)?;
                let received_at = framed.last_read_at();
                let outputs = self
                    .stage
                    .process(&mut self.image, action, &frame, received_at)
                    .map_err(|_| EndCode::Closed)?;
                let mut terminated = false;
                for output in outputs {
                    match output {
                        ActiveStageOutput::ResponseFrame(bytes) => write(framed, &bytes).await?,
                        ActiveStageOutput::Terminate(_) => terminated = true,
                        _ => {}
                    }
                }
                if terminated {
                    return Ok::<(), EndCode>(());
                }
            }
        };
        let _ = timeout(limits::SHUTDOWN, attempt).await;
        EndCode::Closed
    }
}

/// What a deactivation-reactivation sequence negotiated anew.
struct Reactivated {
    size: ironrdp_connector::DesktopSize,
    share_id: u32,
    input_path: InputPath,
    chunk: usize,
    server_pointer: bool,
    software_pointer: bool,
    refresh: bool,
    suppress: bool,
}

/// One write to the server, limited to [`limits::WRITE`].
async fn write(framed: &mut TokioFramed<Stream>, bytes: &[u8]) -> Result<(), EndCode> {
    if bytes.is_empty() {
        return Ok(());
    }
    match timeout(limits::WRITE, framed.write_all(bytes)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(crate::connect::io_end(&error, EndCode::ServerClosed)),
        Err(_) => Err(EndCode::Timeout),
    }
}
