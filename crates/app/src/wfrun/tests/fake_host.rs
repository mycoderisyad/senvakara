//! An in-process SSH host for runner tests (WF-PROD-08): russh answers the
//! commands a run sends from a script of replies, keeps uploaded files in
//! memory through a small SFTP server, and records every command.

use russh::keys::{Algorithm, HashAlg, PrivateKey};
use russh::server::{self, Server as _};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version,
};
use senvakara_adapters_ssh::{Auth, ConnectParams, HostKeyPolicy, Secret, SshConnection};
use std::collections::{BTreeMap, BTreeSet, HashMap};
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

/// A running fake host.
pub(crate) struct FakeHost {
    pub seen: Shared,
    /// Told whenever a hanging script started.
    pub hanging: Arc<Notify>,
    pub conn: Arc<SshConnection>,
}

impl FakeHost {
    /// The commands seen so far whose text holds `needle`.
    pub fn commands_with(&self, needle: &str) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        let found = seen.commands.iter().filter(|c| c.contains(needle));
        found.cloned().collect()
    }
}

/// Starts a host on a loopback port and signs in to it.
pub(crate) async fn start(replies: Replies) -> FakeHost {
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });
    let seen: Shared = Arc::default();
    let hanging = Arc::new(Notify::new());
    let mut host = Host {
        replies: Arc::new(replies),
        seen: seen.clone(),
        hanging: hanging.clone(),
        channels: HashMap::new(),
        pending: HashMap::new(),
        stdin: HashMap::new(),
        hung: Vec::new(),
    };
    tokio::spawn(async move {
        let _ = host.run_on_socket(config, &socket).await;
    });
    let conn = SshConnection::connect(&ConnectParams {
        host: "127.0.0.1".into(),
        port,
        user: "tester".into(),
        auth: Auth::Password(Secret::new("login".to_string())),
        host_key: HostKeyPolicy::Pinned(fingerprint),
        connect_timeout: Duration::from_secs(5),
    })
    .await
    .unwrap();
    FakeHost {
        seen,
        hanging,
        conn,
    }
}

#[derive(Clone)]
struct Host {
    replies: Arc<Replies>,
    seen: Shared,
    hanging: Arc<Notify>,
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
                    handles: HashMap::new(),
                    listed: BTreeSet::new(),
                    next: 0,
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
        if command == "bash -s" {
            let mut out = String::new();
            if stdin.contains("SV_FACT") {
                out.push_str(self.replies.facts);
            }
            if stdin.contains("SV_DONE") {
                out.push_str(self.replies.health);
            }
            self.seen.lock().unwrap().batches.push(stdin);
            session.data(channel, out.into_bytes())?;
            return finish(session, channel, 0);
        }
        let ends = if command.contains("sv-kill") {
            for hung in std::mem::take(&mut self.hung) {
                session.data(hung, b"Terminated\n".to_vec())?;
                finish(session, hung, 143)?;
            }
            Ends::Exit(0)
        } else if command.contains("setsid") && command.contains("-check.sh") {
            self.replies.check
        } else if command.contains("setsid") && command.contains("-apply.sh") {
            self.replies.apply
        } else if command.contains("sudo") && command.ends_with("true") {
            Ends::Exit(if self.replies.sudo_accepts { 0 } else { 1 })
        } else {
            Ends::Exit(0)
        };
        match ends {
            Ends::Exit(code) => finish(session, channel, code),
            Ends::Vanish => session.close(channel),
            Ends::Hang => {
                self.hung.push(channel);
                self.hanging.notify_one();
                Ok(())
            }
        }
    }
}

/// The SFTP side: folders and files in memory, recorded in [`Seen`].
struct Disk {
    seen: Shared,
    handles: HashMap<String, String>,
    listed: BTreeSet<String>,
    next: u32,
}

fn absolute(path: &str) -> String {
    let joined = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("{HOME}/{path}")
    };
    let parts: Vec<&str> = joined
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    format!("/{}", parts.join("/"))
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".into(),
        language_tag: "en-US".into(),
    }
}

fn attrs(dir: bool, size: u64) -> FileAttributes {
    FileAttributes {
        size: Some(size),
        permissions: Some(if dir { 0o040700 } else { 0o100700 }),
        ..FileAttributes::empty()
    }
}

impl Disk {
    fn is_dir(&self, path: &str) -> bool {
        ["/", "/home", HOME].contains(&path) || self.seen.lock().unwrap().dirs.contains(path)
    }

    fn stat(&self, id: u32, path: &str) -> Result<Attrs, StatusCode> {
        let path = absolute(path);
        if self.is_dir(&path) {
            return Ok(Attrs {
                id,
                attrs: attrs(true, 0),
            });
        }
        let seen = self.seen.lock().unwrap();
        let file = seen.files.get(&path).ok_or(StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: attrs(false, file.len() as u64),
        })
    }

    fn handle(&mut self, id: u32, path: String) -> Handle {
        self.next += 1;
        let handle = format!("h{}", self.next);
        self.handles.insert(handle.clone(), path);
        Handle { id, handle }
    }
}

impl russh_sftp::server::Handler for Disk {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        Ok(Name {
            id,
            files: vec![File::dummy(absolute(&path))],
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        Disk::stat(self, id, &path)
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        Disk::stat(self, id, &path)
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _: FileAttributes,
    ) -> Result<Status, Self::Error> {
        self.seen.lock().unwrap().dirs.insert(absolute(&path));
        Ok(ok(id))
    }

    async fn setstat(
        &mut self,
        id: u32,
        _: String,
        _: FileAttributes,
    ) -> Result<Status, Self::Error> {
        Ok(ok(id))
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let path = absolute(&filename);
        {
            let mut seen = self.seen.lock().unwrap();
            let exists = seen.files.contains_key(&path);
            if exists && flags.contains(OpenFlags::EXCLUDE) {
                return Err(StatusCode::Failure);
            }
            if !exists {
                seen.files.insert(path.clone(), Vec::new());
                seen.uploads.push(path.clone());
            }
        }
        Ok(self.handle(id, path))
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let path = self.handles.get(&handle).ok_or(StatusCode::Failure)?;
        let mut seen = self.seen.lock().unwrap();
        let file = seen.files.get_mut(path).ok_or(StatusCode::NoSuchFile)?;
        let end = offset as usize + data.len();
        if file.len() < end {
            file.resize(end, 0);
        }
        file[offset as usize..end].copy_from_slice(&data);
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
        if let Some(path) = self.handles.remove(&handle) {
            let mut seen = self.seen.lock().unwrap();
            if let Some(text) = seen.files.get(&path).cloned() {
                seen.written.insert(path, text);
            }
        }
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        let path = absolute(&path);
        if !self.is_dir(&path) {
            return Err(StatusCode::NoSuchFile);
        }
        Ok(self.handle(id, path))
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, Self::Error> {
        let dir = self
            .handles
            .get(&handle)
            .ok_or(StatusCode::Failure)?
            .clone();
        if !self.listed.insert(handle) {
            return Err(StatusCode::Eof);
        }
        let prefix = format!("{dir}/");
        let seen = self.seen.lock().unwrap();
        let child = |path: &String| {
            path.strip_prefix(&prefix)
                .filter(|n| !n.is_empty() && !n.contains('/'))
                .map(str::to_string)
        };
        let mut files: Vec<File> = seen
            .dirs
            .iter()
            .filter_map(|p| child(p).map(|n| File::new(n, attrs(true, 0))))
            .collect();
        files.extend(seen.files.iter().filter_map(|(p, bytes)| {
            child(p).map(|n| File::new(n, attrs(false, bytes.len() as u64)))
        }));
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        Ok(Name { id, files })
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        let removed = self.seen.lock().unwrap().files.remove(&absolute(&filename));
        removed.map(|_| ok(id)).ok_or(StatusCode::NoSuchFile)
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        self.seen.lock().unwrap().dirs.remove(&absolute(&path));
        Ok(ok(id))
    }
}
