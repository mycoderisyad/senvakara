//! An in-process SSH host for runner tests (WF-PROD-08): russh answers the
//! commands a run sends from a script of replies, keeps uploaded files in
//! memory through a small SFTP server (`disk`), and records every command.
//! [`Knobs`] change what it does while it runs: extra output, a failing
//! apply, damaged writes, slow reads.

mod disk;

use disk::{absolute, Disk};
use russh::keys::{Algorithm, HashAlg, PrivateKey};
use russh::server::{self, Server as _};
use russh::{Channel, ChannelId};
use senvakara_adapters_ssh::{Auth, ConnectParams, HostKeyPolicy, Secret, SshConnection};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Notify;

pub(crate) const HOME: &str = "/home/tester";

/// How the script a run starts ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ends {
    Exit(u32),
    /// The channel closes without an exit status.
    Vanish,
    /// Runs until the run kills its process group.
    Hang,
}

/// What the host answers.
#[derive(Debug, Clone)]
pub(crate) struct Replies {
    pub sudo_accepts: bool,
    pub check: Ends,
    pub apply: Ends,
    /// What the preflight script prints.
    pub preflight: &'static str,
    /// What the host facts probe prints (ADR-035).
    pub facts: &'static str,
    /// What a health batch prints after the facts, if any.
    pub health: &'static str,
}

/// Facts of an Ubuntu 24.04 host with apt and systemd.
pub(crate) const UBUNTU_FACTS: &str = "SV_FACT os_id ubuntu
SV_FACT os_version 24.04
SV_FACT pkg apt
SV_FACT init systemd
SV_FACT sudo yes
SV_FACT end 1
";

/// Facts of a Fedora 41 host with dnf and systemd.
pub(crate) const FEDORA_FACTS: &str = "SV_FACT os_id fedora
SV_FACT os_version 41
SV_FACT pkg dnf
SV_FACT init systemd
SV_FACT sudo yes
SV_FACT end 1
";

/// Preflight output of a roomy Ubuntu 24.04 host with sudo and nothing on
/// the Redis port.
pub(crate) const ROOMY: &str = "SV_PF os ID=ubuntu
SV_PF os VERSION_ID=\"24.04\"
SV_PF disk_free_kb 52428800
SV_PF mem_total_kb 4000000
SV_PF sudo yes
SV_PF ss yes
SV_PF listen 0.0.0.0:22
SV_PF end
";

/// What the host saw.
#[derive(Default)]
pub(crate) struct Seen {
    /// Every command, as the shell-quoted line that arrived.
    pub commands: Vec<String>,
    /// Files on the host now, by path (the run removes its folder at the
    /// end).
    pub files: BTreeMap<String, Vec<u8>>,
    /// Every file ever created over SFTP, in order.
    pub uploads: Vec<String>,
    /// The text of each file when it was last closed, kept after removal.
    pub written: BTreeMap<String, Vec<u8>>,
    /// What each `bash -s` exec received on stdin, in order.
    pub batches: Vec<String>,
    pub dirs: BTreeSet<String>,
}

pub(crate) type Shared = Arc<Mutex<Seen>>;

/// What a test changes while the host runs.
#[derive(Debug, Default)]
pub(crate) struct Knobs {
    /// Standard output of every exec whose command (or `bash -s` input)
    /// holds the needle: (needle, text).
    pub print: Vec<(String, String)>,
    /// Replaces [`Replies::apply`] while set.
    pub apply: Option<Ends>,
    /// Every byte written over SFTP is flipped, as a damaged transfer.
    pub corrupt_writes: bool,
    /// Each SFTP read waits this long; the first one tells `hanging`.
    pub read_delay: Option<Duration>,
    /// Exit statuses of the next `check.sh` runs, in order; then
    /// [`Replies::check`].
    pub checks: VecDeque<u32>,
    /// The exit status of every exec whose command holds the needle:
    /// (needle, status).
    pub exits: Vec<(String, u32)>,
    /// An exec holding this is taken, then the host stops reading for 5 s:
    /// with a small window ([`start_with_window`]) its stdin cannot be sent.
    pub stall_on_exec: Option<String>,
    /// The connection is dropped once an exec holding this has ended.
    pub drop_after: Option<String>,
    /// Every exec whose command holds one of these prints its text and
    /// runs until an `sv-kill` exec, as a followed log does.
    pub hang: Vec<String>,
}

/// A running fake host.
pub(crate) struct FakeHost {
    pub seen: Shared,
    /// Told whenever a hanging script started.
    pub hanging: Arc<Notify>,
    pub conn: Arc<SshConnection>,
    pub knobs: Arc<Mutex<Knobs>>,
    /// The first port it listens on, and its host key's fingerprint.
    pub port: u16,
    pub fingerprint: String,
    server: Host,
    config: Arc<server::Config>,
}

impl FakeHost {
    /// Listens on one more loopback port, as the same host (the same files,
    /// knobs and key); returns the port.
    pub async fn listen_again(&self) -> u16 {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = socket.local_addr().unwrap().port();
        let mut server = self.server.clone();
        let config = self.config.clone();
        tokio::spawn(async move {
            let _ = server.run_on_socket(config, &socket).await;
        });
        port
    }

    /// The commands seen so far whose text holds `needle`.
    pub fn commands_with(&self, needle: &str) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        let found = seen.commands.iter().filter(|c| c.contains(needle));
        found.cloned().collect()
    }

    /// Prints `text` for every exec that holds `needle`.
    pub fn print_on(&self, needle: &str, text: &str) {
        let print = &mut self.knobs.lock().unwrap().print;
        print.push((needle.to_string(), text.to_string()));
    }

    /// Puts a file (and its folders) on the host.
    pub fn put_file(&self, path: &str, bytes: &[u8]) {
        let mut seen = self.seen.lock().unwrap();
        let mut dir = path.rsplit_once('/').map_or("", |(d, _)| d).to_string();
        while !dir.is_empty() {
            seen.dirs.insert(dir.clone());
            dir = dir.rsplit_once('/').map_or("", |(d, _)| d).to_string();
        }
        seen.files.insert(path.to_string(), bytes.to_vec());
    }
}

/// What `sha256sum` prints for `path` on the host, and its exit status: one
/// line ending in `-` for a file, `./relative` lines for a folder.
fn sums(seen: &Seen, path: &str) -> (u32, String) {
    let hex = |bytes: &[u8]| -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    if let Some(bytes) = seen.files.get(path) {
        return (0, format!("{}  -\n", hex(bytes)));
    }
    if !seen.dirs.contains(path) {
        return (4, String::new());
    }
    let prefix = format!("{path}/");
    let lines: String = seen
        .files
        .iter()
        .filter_map(|(p, bytes)| p.strip_prefix(&prefix).map(|rel| (rel, bytes)))
        .map(|(rel, bytes)| format!("{}  ./{rel}\n", hex(bytes)))
        .collect();
    (0, lines)
}

/// Starts a host on a loopback port and signs in to it.
pub(crate) async fn start(replies: Replies) -> FakeHost {
    start_with_window(replies, None).await
}

/// [`start`] with channels that take `window` bytes of input before the
/// client has to wait for the host.
pub(crate) async fn start_with_window(replies: Replies, window: Option<u32>) -> FakeHost {
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let mut config = server::Config {
        keys: vec![key],
        ..Default::default()
    };
    if let Some(window) = window {
        config.window_size = window;
    }
    let config = Arc::new(config);
    let seen: Shared = Arc::default();
    let hanging = Arc::new(Notify::new());
    let knobs: Arc<Mutex<Knobs>> = Arc::default();
    let mut host = Host {
        replies: Arc::new(replies),
        seen: seen.clone(),
        hanging: hanging.clone(),
        knobs: knobs.clone(),
        channels: HashMap::new(),
        pending: HashMap::new(),
        stdin: HashMap::new(),
        hung: Vec::new(),
    };
    let server = host.clone();
    let shared = config.clone();
    tokio::spawn(async move {
        let _ = host.run_on_socket(shared, &socket).await;
    });
    let conn = SshConnection::connect(&ConnectParams {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password(Secret::new("login".to_string())),
        host_key: HostKeyPolicy::Pinned(fingerprint.clone()),
        connect_timeout: Duration::from_secs(5),
    })
    .await
    .unwrap();
    FakeHost {
        seen,
        hanging,
        conn,
        knobs,
        port,
        fingerprint,
        server,
        config,
    }
}

#[derive(Clone)]
struct Host {
    replies: Arc<Replies>,
    seen: Shared,
    hanging: Arc<Notify>,
    knobs: Arc<Mutex<Knobs>>,
    /// Channels opened and not yet used, kept for an SFTP subsystem.
    channels: HashMap<ChannelId, Arc<Mutex<Option<Channel<server::Msg>>>>>,
    /// Commands that answer once their stdin ended.
    pending: HashMap<ChannelId, String>,
    /// What each pending command received on stdin.
    stdin: HashMap<ChannelId, Vec<u8>>,
    /// Scripts that run until killed.
    hung: Vec<ChannelId>,
}

impl server::Server for Host {
    type Handler = Self;
    fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self {
        self.clone()
    }
}

/// Exit `code`, then end of output, then close.
fn finish(
    session: &mut server::Session,
    channel: ChannelId,
    code: u32,
) -> Result<(), russh::Error> {
    session.exit_status_request(channel, code)?;
    session.eof(channel)?;
    session.close(channel)
}

impl server::Handler for Host {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }

    /// Any key signs in: a host record that uses a key file can connect
    /// through the app's own connection path.
    async fn auth_publickey(
        &mut self,
        _: &str,
        _: server::VerifiedPublicKey<'_>,
    ) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.channels
            .insert(channel.id(), Arc::new(Mutex::new(Some(channel))));
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let opened = self
            .channels
            .remove(&channel)
            .and_then(|c| c.lock().unwrap().take());
        match opened {
            Some(opened) if name == "sftp" => {
                session.channel_success(channel)?;
                let disk = Disk {
                    seen: self.seen.clone(),
                    knobs: self.knobs.clone(),
                    hanging: self.hanging.clone(),
                    handles: HashMap::new(),
                    listed: BTreeSet::new(),
                    next: 0,
                    read_once: false,
                };
                russh_sftp::server::run(opened.into_stream(), disk).await;
            }
            _ => session.channel_failure(channel)?,
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        // Data of an exec goes to this handler only; a kept channel would
        // fill up unread.
        self.channels.remove(&channel);
        let command = String::from_utf8_lossy(data).to_string();
        self.seen.lock().unwrap().commands.push(command.clone());
        session.channel_success(channel)?;
        let stall = self.knobs.lock().unwrap().stall_on_exec.clone();
        if stall.is_some_and(|needle| command.contains(&needle)) {
            // Took the request; reads nothing more for a while, so no
            // window comes back for its stdin.
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        // Preflight and the system check use `exec`, which sends no EOF.
        if command.contains("SV_PF") {
            session.data(channel, self.replies.preflight.as_bytes().to_vec())?;
            return finish(session, channel, 0);
        }
        if command.contains("/etc/os-release") {
            session.data(channel, b"ID=ubuntu\nVERSION_ID=\"24.04\"\n".to_vec())?;
            return finish(session, channel, 0);
        }
        // Everything else a run sends through `exec_stream`, which ends
        // stdin with EOF: answer then.
        self.pending.insert(channel, command);
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.pending.contains_key(&channel) {
            self.stdin
                .entry(channel)
                .or_default()
                .extend_from_slice(data);
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let Some(command) = self.pending.remove(&channel) else {
            return Ok(());
        };
        let stdin =
            String::from_utf8_lossy(&self.stdin.remove(&channel).unwrap_or_default()).into_owned();
        // A facts probe, a health batch, or both in one exec.
        let printed: String = {
            let knobs = self.knobs.lock().unwrap();
            let hit = |needle: &str| command.contains(needle) || stdin.contains(needle);
            knobs
                .print
                .iter()
                .filter(|(needle, _)| hit(needle))
                .map(|(_, text)| text.as_str())
                .collect()
        };
        if command == "bash -s" {
            let mut out = String::new();
            if stdin.contains("SV_FACT") {
                out.push_str(self.replies.facts);
            }
            if stdin.contains("SV_DONE") {
                out.push_str(self.replies.health);
            }
            out.push_str(&printed);
            self.seen.lock().unwrap().batches.push(stdin);
            session.data(channel, out.into_bytes())?;
            return finish(session, channel, 0);
        }
        if command.contains("sv-sum") {
            let last = command.rsplit(' ').next().unwrap_or("");
            let path = absolute(last.trim_matches('\''));
            let (code, out) = sums(&self.seen.lock().unwrap(), &path);
            session.data(channel, out.into_bytes())?;
            return finish(session, channel, code);
        }
        if command.contains("sv-detail") && !self.replies.sudo_accepts {
            return finish(session, channel, 1);
        }
        if !printed.is_empty() {
            session.data(channel, printed.into_bytes())?;
        }
        let exit = {
            let knobs = self.knobs.lock().unwrap();
            let exit = knobs
                .exits
                .iter()
                .find(|(needle, _)| command.contains(needle));
            exit.map(|(_, code)| *code)
        };
        let ends = if command.contains("sv-kill") {
            for hung in std::mem::take(&mut self.hung) {
                session.data(hung, b"Terminated\n".to_vec())?;
                finish(session, hung, 143)?;
            }
            Ends::Exit(0)
        } else if let Some(code) = exit {
            Ends::Exit(code)
        } else if self
            .knobs
            .lock()
            .unwrap()
            .hang
            .iter()
            .any(|needle| command.contains(needle))
        {
            Ends::Hang
        } else if command.contains("setsid") && command.contains("-check.sh") {
            let next = self.knobs.lock().unwrap().checks.pop_front();
            next.map_or(self.replies.check, Ends::Exit)
        } else if command.contains("setsid") && command.contains("-apply.sh") {
            self.knobs
                .lock()
                .unwrap()
                .apply
                .unwrap_or(self.replies.apply)
        } else if command.contains("sudo") && command.ends_with("true") {
            Ends::Exit(if self.replies.sudo_accepts { 0 } else { 1 })
        } else {
            Ends::Exit(0)
        };
        let drop = self.knobs.lock().unwrap().drop_after.clone();
        let drop = drop.is_some_and(|needle| command.contains(&needle));
        match ends {
            Ends::Exit(code) => {
                finish(session, channel, code)?;
                if drop {
                    session.disconnect(russh::Disconnect::ByApplication, "gone", "")?;
                }
                Ok(())
            }
            Ends::Vanish => session.close(channel),
            Ends::Hang => {
                self.hung.push(channel);
                self.hanging.notify_one();
                Ok(())
            }
        }
    }
}
