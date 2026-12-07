//! The `App` methods for terminals and local shells.

use crate::{terminal, App, CmdResult, LocalShell, ShellRequest, Sink, TermEvent};
use std::sync::Arc;

impl App {
    /// Open a shell. Output and the final [`TermEvent::Exit`] go to `sink`.
    pub async fn term_open(
        self: &Arc<Self>,
        shell: ShellRequest,
        cols: u16,
        rows: u16,
        sink: Sink<TermEvent>,
    ) -> CmdResult<u32> {
        on_rt!(self, terminal::term_open(shell, cols, rows, sink))
    }

    /// Queue input; applied in order by the session's writer.
    pub fn term_write(&self, id: u32, data: Vec<u8>) -> CmdResult<()> {
        terminal::term_write(self, id, data)
    }

    /// Queue a resize behind the input already queued.
    pub fn term_resize(&self, id: u32, cols: u16, rows: u16) -> CmdResult<()> {
        terminal::term_resize(self, id, cols, rows)
    }

    /// Kill the local shell or close the SSH channel. No `Exit` is promised.
    pub fn term_close(&self, id: u32) -> CmdResult<()> {
        terminal::term_close(self, id)
    }

    /// Installed WSL distributions.
    pub async fn wsl_distros(&self) -> CmdResult<Vec<String>> {
        self.run(terminal::wsl_distros()).await
    }

    /// The shells a local terminal can start: Windows PowerShell, PowerShell
    /// 7, Command Prompt, Git Bash and the WSL distributions, leaving out
    /// what is not installed. Looks every time it is called; the caller
    /// keeps the list.
    pub async fn local_shells(&self) -> CmdResult<Vec<LocalShell>> {
        self.run(terminal::local_shells()).await
    }
}
