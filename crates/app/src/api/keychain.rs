//! The `App` methods for the keychain.

use crate::{keychain, App, CmdResult, KeyCreate, KeyImport, KeyUpdate, KeyView};
use std::sync::Arc;

impl App {
    pub fn keychain_list(&self) -> CmdResult<Vec<KeyView>> {
        keychain::keychain_list(&self.state)
    }

    /// Add a key. The private key is unlocked once to prove the passphrase
    /// fits; its text and passphrase go to the OS store only.
    pub async fn keychain_create(self: &Arc<Self>, input: KeyCreate) -> CmdResult<KeyView> {
        let app = self.clone();
        self.blocking(move || keychain::keychain_create(&app.state, input))
            .await
    }

    pub async fn keychain_update(
        self: &Arc<Self>,
        id: String,
        input: KeyUpdate,
    ) -> CmdResult<KeyView> {
        let app = self.clone();
        self.blocking(move || keychain::keychain_update(&app.state, &id, input))
            .await
    }

    /// Refused while a host still signs in with the key.
    pub async fn keychain_delete(self: &Arc<Self>, id: String) -> CmdResult<()> {
        let app = self.clone();
        self.blocking(move || keychain::keychain_delete(&app.state, &id))
            .await
    }

    /// Whether the key file at `path` asks for a passphrase. Fails when the file cannot be
    /// read or is no key file; the key text never leaves the backend.
    pub async fn key_file_is_encrypted(&self, path: std::path::PathBuf) -> CmdResult<bool> {
        self.blocking(move || keychain::key_file_is_encrypted(&path))
            .await
    }

    /// Read a key file for the "new key" form; nothing is stored.
    pub async fn keychain_import_file(&self, path: std::path::PathBuf) -> CmdResult<KeyImport> {
        self.blocking(move || keychain::keychain_import_file(&path))
            .await
    }
}
