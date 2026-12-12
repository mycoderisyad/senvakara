//! The per-host write secret (`docs/API.md` §12.6, `MONITORING.md` §10).
//!
//! 32 random bytes per host, kept only in the OS credential store under
//! `monitor-agent-<host id>`. The install gets only their
//! [`SecretHash`] (`secret_sha256`); the secret travels only inside write
//! requests to the agent, over SSH. Never in SQLite, a log, an error, a
//! workflow or `Debug` output.

use std::fmt;

use senvakara_core::{CoreError, ErrorCode};
use senvakara_monitor_core::protocol::{SecretHash, WriteAuth, SECRET_LEN};
use senvakara_secrets::SecretStore;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::monitoring::connections::vault::Vault;
use crate::state::{to_core, CmdResult};

/// The credential-store name of a host's write secret.
pub(crate) fn secret_name(host_id: &str) -> String {
    format!("monitor-agent-{host_id}")
}

/// A write secret as 64 lowercase hex characters. Its `Debug` hides it.
#[derive(Clone)]
pub(crate) struct HostSecret(Zeroizing<String>);

impl fmt::Debug for HostSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HostSecret(..)")
    }
}

impl HostSecret {
    /// A fresh secret from the OS random source: SHA-256 over three v4
    /// UUIDs (366 random bits from `getrandom`), so all 256 bits are
    /// random without a new dependency.
    pub(crate) fn generate() -> Self {
        let mut hasher = Sha256::new();
        for _ in 0..3 {
            hasher.update(uuid::Uuid::new_v4().as_bytes());
        }
        let bytes: [u8; SECRET_LEN] = hasher.finalize().into();
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        HostSecret(Zeroizing::new(hex))
    }

    /// A stored secret, `None` when it is not 64 hex characters.
    fn parse(text: &str) -> Option<Self> {
        SecretHash::of_secret_hex(text)?;
        Some(HostSecret(Zeroizing::new(text.to_ascii_lowercase())))
    }

    /// What the install module gets: the hash, never the secret.
    pub(crate) fn hash_hex(&self) -> String {
        SecretHash::of_secret_hex(&self.0)
            .map(|hash| hash.to_hex())
            .unwrap_or_default()
    }

    /// The `auth` member of a write request.
    pub(crate) fn auth(&self) -> WriteAuth {
        WriteAuth {
            secret: self.0.to_string(),
        }
    }
}

/// The OS credential store, worded for the agent's secret.
pub(crate) struct AgentVault<'a>(pub(crate) Option<&'a SecretStore>);

impl AgentVault<'_> {
    fn store(&self) -> CmdResult<&SecretStore> {
        self.0.ok_or_else(|| {
            CoreError::new(
                ErrorCode::UnsupportedCapability,
                "Credential Manager is not available, so the agent's write secret cannot be kept.",
            )
        })
    }
}

impl Vault for AgentVault<'_> {
    fn put(&self, name: &str, value: &str) -> CmdResult<()> {
        self.store()?
            .put_named(name, value)
            .map_err(|e| to_core("save the agent's write secret", e.into()))
    }

    fn get(&self, name: &str) -> CmdResult<Option<Zeroizing<String>>> {
        Ok(self
            .store()?
            .get(name)
            .map_err(|e| to_core("read the agent's write secret", e.into()))?
            .map(Zeroizing::new))
    }

    fn delete(&self, name: &str) -> CmdResult<()> {
        self.store()?
            .delete(name)
            .map_err(|e| to_core("delete the agent's write secret", e.into()))
    }
}

/// The saved secret of `host_id`, `None` when there is none (or what is
/// stored is not a secret).
pub(crate) fn saved(vault: &dyn Vault, host_id: &str) -> CmdResult<Option<HostSecret>> {
    Ok(vault
        .get(&secret_name(host_id))?
        .and_then(|text| HostSecret::parse(&text)))
}

/// The saved secret of `host_id`, or a new one, saved first.
pub(crate) fn saved_or_new(vault: &dyn Vault, host_id: &str) -> CmdResult<HostSecret> {
    if let Some(secret) = saved(vault, host_id)? {
        return Ok(secret);
    }
    let secret = HostSecret::generate();
    vault.put(&secret_name(host_id), &secret.0)?;
    Ok(secret)
}

/// Deletes the secret of `host_id`; deleting one that is gone is fine.
pub(crate) fn forget(vault: &dyn Vault, host_id: &str) -> CmdResult<()> {
    vault.delete(&secret_name(host_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitoring::connections::tests::FakeVault;

    #[test]
    fn a_secret_is_random_hex_and_only_its_hash_is_handed_out() {
        let a = HostSecret::generate();
        let b = HostSecret::generate();
        assert_eq!(a.0.len(), 64);
        assert!(a
            .0
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(a.0.as_str(), b.0.as_str());
        let hash = a.hash_hex();
        assert_eq!(hash.len(), 64);
        assert_ne!(hash, a.0.as_str());
        assert!(SecretHash::from_hex(&hash)
            .unwrap()
            .matches(&a.auth().secret));
        assert_eq!(format!("{a:?}"), "HostSecret(..)");
        assert!(!format!("{:?}", a.auth()).contains(&a.0[..8]));
    }

    #[test]
    fn a_host_keeps_its_secret_until_it_is_forgotten() {
        let vault = FakeVault::default();
        assert!(saved(&vault, "h1").unwrap().is_none());
        let first = saved_or_new(&vault, "h1").unwrap();
        let again = saved_or_new(&vault, "h1").unwrap();
        assert_eq!(first.0.as_str(), again.0.as_str());
        let other = saved_or_new(&vault, "h2").unwrap();
        assert_ne!(first.0.as_str(), other.0.as_str());
        forget(&vault, "h1").unwrap();
        forget(&vault, "h1").unwrap();
        assert!(saved(&vault, "h1").unwrap().is_none());
        let names: Vec<String> = vault.entries.lock().unwrap().keys().cloned().collect();
        assert_eq!(names, ["monitor-agent-h2"]);
    }

    #[test]
    fn something_stored_that_is_not_a_secret_counts_as_none() {
        let vault = FakeVault::default();
        vault.put(&secret_name("h1"), "not a secret").unwrap();
        assert!(saved(&vault, "h1").unwrap().is_none());
        let fresh = saved_or_new(&vault, "h1").unwrap();
        assert_eq!(fresh.0.len(), 64);
    }
}
