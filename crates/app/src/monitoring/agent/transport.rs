//! Reaching a host's agent over the host's own SSH connection (ADR-044,
//! `docs/API.md` §12.1): a `direct-streamlocal` channel to the agent's
//! socket, else one long-lived exec of `senvakara-agent query` carrying the
//! same bytes. Every refusal of the channel looks the same, so the exec's
//! answer tells why there is no agent: its error text, or a shell's "not
//! found".
//!
//! Nothing here asks the user: a host whose connection would need a
//! password, a passphrase or a new host key is skipped
//! ([`Finding::NeedsUser`]), as the agentless reads are.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::Duration;

use senvakara_adapters_ssh::{SshConnection, SshPtyEvent};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::monitoring::collect;
use crate::monitoring::scheduler::Access;
use crate::App;

/// Where the install module puts the agent's socket and binary.
pub(crate) const SOCKET: &str = "/run/senvakara/agent.sock";
pub(crate) const AGENT_BIN: &str = "/usr/local/bin/senvakara-agent";

/// Longest the channel or the exec may take to open.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
/// Bytes buffered between the exec and the client, each way.
const PIPE_BYTES: usize = 256 * 1024;

/// A byte stream to an agent.
pub(crate) trait Duplex: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> Duplex for T {}

pub(crate) type Stream = Box<dyn Duplex>;

/// How the stream reaches the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// `direct-streamlocal` to the socket.
    Socket,
    /// `senvakara-agent query` over an exec, when sshd refuses the channel.
    Exec,
}

/// Why there is no agent to talk to on a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Finding {
    /// Reaching the host would need the user.
    NeedsUser(String),
    /// No agent binary on the host.
    NotInstalled,
    /// The binary is there but its socket is not: the service is stopped.
    NotRunning,
    /// The SSH account may not use the socket: not in the agent's group,
    /// or not signed in again since it was added.
    NotInGroup,
    /// The account answers with something else (a forced command), which
    /// leaves no transport.
    NoTransport,
    /// SSH or the agent failed; the sentence says how.
    Failed(String),
}

impl Finding {
    /// One plain sentence that names the next step.
    pub(crate) fn sentence(&self) -> String {
        match self {
            Finding::NeedsUser(reason) => reason.clone(),
            Finding::NotInstalled => "The agent is not installed on this host".into(),
            Finding::NotRunning => {
                "The agent is installed but not running: open its workflow and look at its \
                 health"
                    .into()
            }
            Finding::NotInGroup => {
                "This account may not use the agent yet: sign in again after the install, or \
                 run the install with \"Let me read the agent\" on"
                    .into()
            }
            Finding::NoTransport => {
                "The SSH account runs a forced command, which leaves no way to reach the agent"
                    .into()
            }
            Finding::Failed(reason) => reason.clone(),
        }
    }
}

/// Why `senvakara-agent query` (or the shell before it) printed `said`
/// instead of a frame.
pub(crate) fn diagnose(said: &str) -> Finding {
    let text = said.to_ascii_lowercase();
    if text.contains("cannot connect to") {
        if text.contains("permission denied") {
            Finding::NotInGroup
        } else {
            Finding::NotRunning
        }
    } else if text.contains("not found") || text.contains("no such file") {
        Finding::NotInstalled
    } else if text.is_empty() {
        Finding::Failed("The agent closed the connection without a word".into())
    } else {
        Finding::NoTransport
    }
}

/// Opens streams to agents. SSH in the app, in-memory pipes in the tests.
pub(crate) trait Dialer: Send + Sync + 'static {
    /// A stream to the agent of `host_id`, how it got there, and the
    /// identity of the SSH connection it rides on (a reconnect changes it).
    fn dial(&self, host_id: &str) -> DialFuture;
    /// The identity of the host's connection now, `None` when it is down.
    fn generation(&self, host_id: &str) -> Option<usize>;
}

pub(crate) type DialFuture =
    Pin<Box<dyn Future<Output = Result<(Stream, Route, usize), Finding>> + Send>>;

/// The identity of a pooled connection.
fn identity(conn: &Arc<SshConnection>) -> usize {
    Arc::as_ptr(conn) as usize
}

/// The app's dialer: the host's pooled SSH connection.
pub(crate) struct SshDialer {
    pub(crate) app: Weak<App>,
}

impl Dialer for SshDialer {
    fn dial(&self, host_id: &str) -> DialFuture {
        let (app, host_id) = (self.app.clone(), host_id.to_string());
        Box::pin(async move {
            let app = app
                .upgrade()
                .ok_or_else(|| Finding::Failed("The app is closing".into()))?;
            if let Access::NeedsUser(reason) = collect::access(&app, &host_id) {
                return Err(Finding::NeedsUser(reason));
            }
            let conn = app
                .state
                .connection(&host_id)
                .await
                .map_err(|e| Finding::Failed(e.message))?;
            let generation = identity(&conn);
            let (stream, route) = open(&conn).await?;
            Ok((stream, route, generation))
        })
    }

    fn generation(&self, host_id: &str) -> Option<usize> {
        let app = self.app.upgrade()?;
        app.state.live(host_id).as_ref().map(identity)
    }
}

/// The channel to the socket, else the `query` exec.
async fn open(conn: &Arc<SshConnection>) -> Result<(Stream, Route), Finding> {
    let channel = tokio::time::timeout(OPEN_TIMEOUT, conn.open_unix_socket(SOCKET)).await;
    if let Ok(Ok(stream)) = channel {
        return Ok((Box::new(stream), Route::Socket));
    }
    let spawned = tokio::time::timeout(OPEN_TIMEOUT, conn.spawn(&[AGENT_BIN, "query"]))
        .await
        .map_err(|_| Finding::Failed("The host did not start the agent's relay in time".into()))?
        .map_err(|e| {
            Finding::Failed(crate::state::to_core("reach the monitoring agent", e).message)
        })?;
    Ok((Box::new(pipe(spawned)), Route::Exec))
}

/// Joins an exec's writer and reader into one stream. Its standard error
/// comes through as data too, which is what tells why `query` failed.
fn pipe(
    (writer, mut reader): (
        senvakara_adapters_ssh::SshPtyWriter,
        senvakara_adapters_ssh::SshPtyReader,
    ),
) -> tokio::io::DuplexStream {
    let (ours, theirs) = tokio::io::duplex(PIPE_BYTES);
    let (mut from_client, mut to_client) = tokio::io::split(theirs);
    tokio::spawn(async move {
        while let Some(SshPtyEvent::Data(bytes)) = reader.next().await {
            if to_client.write_all(&bytes).await.is_err() {
                break;
            }
        }
        let _ = to_client.shutdown().await;
    });
    tokio::spawn(async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match from_client.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if writer.write(&buf[..read]).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = writer.close().await;
    });
    ours
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_relay_s_words_say_why_there_is_no_agent() {
        let cases = [
            (
                "query: cannot connect to /run/senvakara/agent.sock: Permission denied (os error 13)",
                Finding::NotInGroup,
            ),
            (
                "query: cannot connect to /run/senvakara/agent.sock: No such file or directory (os error 2)",
                Finding::NotRunning,
            ),
            (
                "query: cannot connect to /run/senvakara/agent.sock: Connection refused (os error 111)",
                Finding::NotRunning,
            ),
            (
                "sh: 1: /usr/local/bin/senvakara-agent: not found",
                Finding::NotInstalled,
            ),
            (
                "bash: /usr/local/bin/senvakara-agent: No such file or directory",
                Finding::NotInstalled,
            ),
            ("This account is for backups only.", Finding::NoTransport),
        ];
        for (said, finding) in cases {
            assert_eq!(diagnose(said), finding, "{said}");
        }
        assert!(matches!(diagnose(""), Finding::Failed(_)));
    }

    #[test]
    fn every_finding_is_a_sentence_without_a_code() {
        for finding in [
            Finding::NotInstalled,
            Finding::NotRunning,
            Finding::NotInGroup,
            Finding::NoTransport,
        ] {
            let sentence = finding.sentence();
            assert!(sentence.starts_with("The") || sentence.starts_with("This"));
            assert!(!sentence.contains("os error"), "{sentence}");
        }
    }
}
