//! SSH side: targets read from `tools/spikes/hosts.local`, host keys checked
//! against a known_hosts file, key or password sign-in. Nothing here prints
//! an address, a user name, a password or a key path.

use anyhow::{anyhow, bail, Context, Result};
use russh::client::{self, Handle, Session};
use russh::keys::{check_known_hosts_path, load_secret_key, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{ChannelId, ChannelOpenFailure};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub enum Auth {
    Key(PathBuf),
    Password(String),
}

pub struct Target {
    pub addr: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
}

/// Reads one line of `hosts.local`: `name | address | port | user | auth`,
/// auth `password: X` or `key: PATH (comment)`.
pub fn target(hosts_file: &str, name: &str) -> Result<Target> {
    let text = std::fs::read_to_string(hosts_file).context("read hosts.local")?;
    for line in text.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('|').map(str::trim).collect();
        if cols.len() < 5 || cols[0] != name {
            continue;
        }
        let auth = if let Some(p) = cols[4].strip_prefix("password:") {
            Auth::Password(p.split_whitespace().next().unwrap_or("").to_string())
        } else if let Some(k) = cols[4].strip_prefix("key:") {
            Auth::Key(PathBuf::from(k.split_whitespace().next().unwrap_or("")))
        } else {
            bail!("hosts.local: unknown auth for {name}");
        };
        return Ok(Target {
            addr: cols[1].to_string(),
            port: cols[2].parse().context("port")?,
            user: cols[3].to_string(),
            auth,
        });
    }
    bail!("hosts.local: no host named {name}")
}

pub struct H {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    /// Why the host key was refused, if it was.
    pub key_verdict: Arc<Mutex<Option<String>>>,
    /// The last CHANNEL_OPEN_FAILURE with the server's own description.
    pub open_failure: Arc<Mutex<Option<String>>>,
}

impl client::Handler for H {
    type Error = russh::Error;

    async fn check_server_key(&mut self, k: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = k else {
            *self.key_verdict.lock().unwrap() = Some("host certificate offered: refused".into());
            return Ok(false);
        };
        let ok = match check_known_hosts_path(&self.host, self.port, key, &self.known_hosts) {
            Ok(true) => true,
            Ok(false) => {
                *self.key_verdict.lock().unwrap() = Some("host key not in known_hosts".into());
                false
            }
            Err(e) => {
                *self.key_verdict.lock().unwrap() = Some(format!("known_hosts: {e}"));
                false
            }
        };
        Ok(ok)
    }

    async fn channel_open_failure(
        &mut self,
        _channel: ChannelId,
        reason: ChannelOpenFailure,
        description: &str,
        _language: &str,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        *self.open_failure.lock().unwrap() = Some(format!(
            "SSH_MSG_CHANNEL_OPEN_FAILURE reason {} ({reason:?}), server description {description:?}",
            reason.code()
        ));
        Ok(())
    }
}

pub struct Conn {
    pub handle: Handle<H>,
    pub open_failure: Arc<Mutex<Option<String>>>,
}

pub async fn connect(t: &Target, known_hosts: &str, nodelay: bool) -> Result<Conn> {
    let key_verdict = Arc::new(Mutex::new(None));
    let open_failure = Arc::new(Mutex::new(None));
    let handler = H {
        host: t.addr.clone(),
        port: t.port,
        known_hosts: PathBuf::from(known_hosts),
        key_verdict: key_verdict.clone(),
        open_failure: open_failure.clone(),
    };
    // Same timers as crates/adapters-ssh; `nodelay` is off there.
    let config = Arc::new(client::Config {
        inactivity_timeout: Some(Duration::from_secs(300)),
        keepalive_interval: Some(Duration::from_secs(15)),
        nodelay,
        ..Default::default()
    });
    let connecting = client::connect(config, (t.addr.as_str(), t.port), handler);
    let mut handle = match tokio::time::timeout(Duration::from_secs(20), connecting).await {
        Err(_) => bail!("connect timed out"),
        Ok(Err(e)) => {
            let why = key_verdict.lock().unwrap().clone();
            bail!("connect failed: {e} (host key: {})", why.unwrap_or("accepted".into()))
        }
        Ok(Ok(h)) => h,
    };
    let ok = match &t.auth {
        Auth::Key(path) => {
            let key = load_secret_key(path, None).map_err(|e| anyhow!("load key: {e}"))?;
            let hash = handle.best_supported_rsa_hash().await?.flatten();
            handle
                .authenticate_publickey(&t.user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await?
                .success()
        }
        Auth::Password(pw) => handle.authenticate_password(&t.user, pw).await?.success(),
    };
    if !ok {
        bail!("authentication refused");
    }
    Ok(Conn {
        handle,
        open_failure,
    })
}
