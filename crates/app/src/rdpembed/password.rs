//! The embedded client's saved password: an entry Senvakara owns in the OS
//! credential store, named by `rdp_settings.password_ref`. It is separate
//! from the `TERMSRV/<address>` entry `mstsc.exe` reads (ADR-026), which is
//! never read here. The password is never read back for the UI.

use super::ipc::MAX_PASSWORD;
use super::trust::{endpoint, refused, trust_view, RdpTrust};
use super::RdpEnd;
use crate::logging;
use crate::state::{db_err, to_core, AppState, CmdResult};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_secrets::SecretStore;
use senvakara_storage::RdpEndpoint;
use zeroize::Zeroizing;

fn store(state: &AppState) -> CmdResult<&SecretStore> {
    state.secrets.as_ref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::UnsupportedCapability,
            "credential store unavailable",
        )
    })
}

/// Save (`Some`, not empty) or clear the embedded client's password of a
/// Remote Desktop host. Blocking (credential store).
pub(crate) fn set_password(
    state: &AppState,
    host_id: &str,
    password: Option<Zeroizing<String>>,
) -> CmdResult<RdpTrust> {
    let store = store(state)?;
    let old = match endpoint(&state.db.lock().unwrap(), host_id) {
        Ok(rdp) => rdp.password_ref,
        Err(RdpEnd::Refused(error)) => return Err(error),
        Err(other) => return Err(CoreError::internal(other.message())),
    };
    let new_ref = match password.as_deref().filter(|p| !p.is_empty()) {
        Some(p) if p.len() > MAX_PASSWORD => {
            return Err(CoreError::new(
                ErrorCode::InvalidInput,
                "the password is longer than 1024 bytes",
            ))
        }
        Some(p) => Some(
            store
                .put(p)
                .map_err(|e| to_core("save remote desktop password", e.into()))?,
        ),
        None => None,
    };
    drop(password);
    let swapped = state
        .db
        .lock()
        .unwrap()
        .set_rdp_password_ref(host_id, new_ref.as_deref());
    if let Err(error) = swapped {
        // The row does not point at the new secret: do not leave it behind.
        if let Some(reference) = &new_ref {
            let _ = store.delete(reference);
        }
        return Err(db_err("remote desktop password", error));
    }
    if let Some(reference) = old {
        let _ = store.delete(&reference);
    }
    logging::info(&format!(
        "embedded remote desktop password {} for host {host_id}",
        if new_ref.is_some() {
            "saved"
        } else {
            "cleared"
        }
    ));
    trust_view(state, host_id)
}

/// The saved password behind `reference`, for one connection. Blocking.
pub(super) fn saved(
    state: &AppState,
    reference: Option<&str>,
) -> Result<Zeroizing<String>, RdpEnd> {
    let missing = || {
        refused(
            ErrorCode::Unauthenticated,
            "no password is saved for this host; enter it to connect",
        )
    };
    let reference = reference.ok_or_else(missing)?;
    let store = store(state).map_err(RdpEnd::Refused)?;
    match store.get(reference) {
        // Moved, not copied, into memory that is wiped when dropped.
        Ok(Some(password)) => Ok(Zeroizing::new(password)),
        Ok(None) => Err(missing()),
        Err(error) => Err(RdpEnd::Refused(to_core(
            "read remote desktop password",
            error.into(),
        ))),
    }
}

/// Remove a saved password from the OS store (the host is being deleted).
pub(crate) fn forget_saved_password(store: &SecretStore, reference: &str) -> CmdResult<()> {
    store
        .delete(reference)
        .map_err(|e| to_core("delete remote desktop password", e.into()))
}

/// After an edit: a saved password belongs to the old address and user
/// name, so it is removed when either changed and the user is asked again.
pub(crate) fn forget_moved_password(
    state: &AppState,
    host_id: &str,
    before: Option<&RdpEndpoint>,
    after: Option<&RdpEndpoint>,
) -> CmdResult<()> {
    let (Some(before), Some(after)) = (before, after) else {
        return Ok(());
    };
    let Some(reference) = before.password_ref.as_deref() else {
        return Ok(());
    };
    if before.address == after.address && before.username == after.username {
        return Ok(());
    }
    state
        .db
        .lock()
        .unwrap()
        .set_rdp_password_ref(host_id, None)
        .map_err(|e| db_err("remote desktop password", e))?;
    if let Some(store) = &state.secrets {
        forget_saved_password(store, reference)?;
    }
    logging::info(&format!(
        "embedded remote desktop password cleared for host {host_id}: its address or user changed"
    ));
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use senvakara_storage::{HostUpsert, Protocol, SshAuth};

    fn rdp_host(address: &str, username: &str) -> HostUpsert {
        HostUpsert {
            display_name: "Office PC".into(),
            os_family: "windows".into(),
            protocol: Protocol::Rdp,
            address: address.into(),
            port: 3389,
            username: username.into(),
            auth: SshAuth::Password,
            group_name: None,
            tags: Vec::new(),
            startup_snippet: None,
        }
    }

    /// Against the real Windows Credential Manager; the entry is removed
    /// again.
    #[test]
    fn a_saved_password_reads_back_once_and_goes_when_the_user_changes() {
        let dir = std::env::temp_dir().join(format!("svk-rdpembed-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = AppState::open(dir.join("test.db")).unwrap();
        let id = {
            let db = state.db.get_mut().unwrap();
            db.create_host(&rdp_host("192.0.2.30", "alice")).unwrap().id
        };
        let view = set_password(&state, &id, Some(Zeroizing::new("not-a-real-pw".into())));
        assert!(view.unwrap().has_saved_password);
        let reference = state
            .db
            .lock()
            .unwrap()
            .get_host(&id)
            .unwrap()
            .rdp
            .unwrap()
            .password_ref;
        assert_eq!(
            saved(&state, reference.as_deref()).unwrap().as_str(),
            "not-a-real-pw"
        );
        assert!(!reference.as_deref().unwrap().contains("not-a-real-pw"));

        let db = state.db.get_mut().unwrap();
        let before = db.get_host(&id).unwrap();
        let after = db.update_host(&id, &rdp_host("192.0.2.30", "bob")).unwrap();
        forget_moved_password(&state, &id, before.rdp.as_ref(), after.rdp.as_ref()).unwrap();
        assert!(!trust_view(&state, &id).unwrap().has_saved_password);
        let gone = saved(&state, reference.as_deref()).unwrap_err();
        assert!(matches!(gone, RdpEnd::Refused(ref e) if e.code == ErrorCode::Unauthenticated));
        assert!(saved(&state, None).is_err());
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }
}
