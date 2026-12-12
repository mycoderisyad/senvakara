//! Where a connection's token is kept: Credential Manager through
//! `senvakara_secrets::SecretStore`, the store GitHub's tokens use, under a
//! name derived from the connection id. A trait, so the tests use a fake.

use senvakara_core::{CoreError, ErrorCode};
use senvakara_secrets::SecretStore;
use zeroize::Zeroizing;

use crate::state::{to_core, CmdResult};

/// The credential-store name of a connection's token.
pub(crate) fn secret_name(connection_id: &str) -> String {
    format!("monitor-connection-{connection_id}")
}

/// The credential store as the connections see it.
pub(crate) trait Vault: Send + Sync {
    /// Stores `value` under `name`, replacing what was there.
    fn put(&self, name: &str, value: &str) -> CmdResult<()>;
    /// `None` when the entry is gone.
    fn get(&self, name: &str) -> CmdResult<Option<Zeroizing<String>>>;
    /// Deleting an entry that is gone is fine.
    fn delete(&self, name: &str) -> CmdResult<()>;
}

/// Credential Manager, or an error on every call when it is unavailable.
pub(crate) struct StoreVault<'a>(pub(crate) Option<&'a SecretStore>);

impl StoreVault<'_> {
    fn store(&self) -> CmdResult<&SecretStore> {
        self.0.ok_or_else(|| {
            CoreError::new(
                ErrorCode::UnsupportedCapability,
                "Credential Manager is not available, so no provider token can be kept.",
            )
        })
    }
}

impl Vault for StoreVault<'_> {
    fn put(&self, name: &str, value: &str) -> CmdResult<()> {
        self.store()?
            .put_named(name, value)
            .map_err(|e| to_core("save a provider token", e.into()))
    }

    fn get(&self, name: &str) -> CmdResult<Option<Zeroizing<String>>> {
        Ok(self
            .store()?
            .get(name)
            .map_err(|e| to_core("read a provider token", e.into()))?
            .map(Zeroizing::new))
    }

    fn delete(&self, name: &str) -> CmdResult<()> {
        self.store()?
            .delete(name)
            .map_err(|e| to_core("delete a provider token", e.into()))
    }
}
