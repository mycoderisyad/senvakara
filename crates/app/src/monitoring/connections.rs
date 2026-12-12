//! Provider connections (MON-IMPL-23, ADR-046): the user pastes a token
//! for Vercel, Cloudflare or Supabase, the app checks it with the provider
//! and keeps it in Credential Manager under a name derived from the
//! connection id ([`vault::secret_name`]). SQLite keeps only the provider,
//! a name, the scope and how the last check went.
//!
//! A token is read right before a call, wrapped in the adapters' `Token`
//! (wiped when dropped, never shown by `Debug`) and sent only to its
//! provider's API host. It never reaches a log, an error, an event, a host
//! or a workflow; every sentence built from a provider's answer has the
//! token blanked out once more. A wrong, expired or revoked token ends in
//! the typed state [`ConnectionState::ConnectAgain`], never in an error
//! dump. Blocking: the work runs on the blocking pool.

mod permissions;
pub(crate) mod vault;

#[cfg(test)]
pub(crate) mod tests;

pub use permissions::{permissions, ProviderPermissions};

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use senvakara_adapters_providers::https::Token;
use senvakara_adapters_providers::{Error as PError, TokenCheck};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_storage::{new_connection_id, ConnectionRecord, ConnectionSave, Db, StorageError};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::providers::ProviderApi;
use crate::state::{db_err, CmdResult};
use crate::App;
use vault::{secret_name, StoreVault, Vault};

/// A provider a token is pasted for. GitHub signs in through its own
/// device flow (ADR-032) and is not one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Vercel,
    Cloudflare,
    Supabase,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 3] = [Self::Vercel, Self::Cloudflare, Self::Supabase];

    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vercel => "vercel",
            Self::Cloudflare => "cloudflare",
            Self::Supabase => "supabase",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }

    /// The provider's name for the user.
    pub fn label(self) -> &'static str {
        match self {
            Self::Vercel => "Vercel",
            Self::Cloudflare => "Cloudflare",
            Self::Supabase => "Supabase",
        }
    }
}

/// How a connection stands, shown in place of its data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum ConnectionState {
    /// Saved but not checked since (an older row).
    Unchecked,
    Ok,
    /// The provider refuses the token: wrong, expired or revoked.
    ConnectAgain,
    /// The token works but lacks these permissions.
    MissingPermission {
        missing: Vec<String>,
    },
    /// The last check could not reach the provider.
    Unreachable,
}

/// A connection as the Connections screen shows it. Holds no token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConnectionView {
    pub id: String,
    pub provider: ProviderKind,
    pub name: String,
    pub scope: Option<String>,
    pub created_at: String,
    pub checked_at: Option<String>,
    pub state: ConnectionState,
    /// One or two sentences for the state, with the next step.
    pub sentence: String,
}

/// What a token check found, before anything is saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub enum CheckOutcome {
    /// The provider accepts the token.
    Accepted {
        owner: String,
        expires_at_ms: Option<i64>,
        /// Permissions the app needs that the provider refused, named as
        /// the provider's token page names them.
        missing: Vec<String>,
        sentence: String,
    },
    /// Wrong, expired or revoked.
    ConnectAgain { sentence: String },
    /// Refused for another reason, or the provider could not be reached.
    Refused { sentence: String },
}

const CONNECT_AGAIN: &str = "The provider does not accept this token: it is wrong, \
     expired or revoked. Create a new token and connect again.";
const GONE_FROM_STORE: &str = "The token is no longer in Credential Manager. Connect \
     again with a new token.";

/// The section's connection state inside `monitoring::Service`.
#[derive(Default)]
pub(crate) struct State {
    /// A fake credential store for the tests; Credential Manager otherwise.
    vault: OnceLock<Arc<dyn Vault>>,
}

impl State {
    #[cfg(test)]
    pub(crate) fn set_vault(&self, vault: Arc<dyn Vault>) {
        let _ = self.vault.set(vault);
    }
}

/// What the connection functions touch, so the tests can swap the store
/// and the provider calls.
pub(crate) struct Env<'a> {
    pub db: &'a Mutex<Db>,
    pub vault: &'a dyn Vault,
    pub api: &'a dyn ProviderApi,
}

impl Env<'_> {
    pub(crate) fn db(&self) -> MutexGuard<'_, Db> {
        self.db.lock().unwrap()
    }
}

/// Runs `work` with the app's database, credential store and providers.
pub(crate) fn with_env<T>(app: &App, work: impl FnOnce(&Env<'_>) -> T) -> T {
    let api = app.monitor.service.providers.api();
    let store = StoreVault(app.state.secrets.as_ref());
    let vault: &dyn Vault = match app.monitor.service.connections.vault.get() {
        Some(fake) => fake.as_ref(),
        None => &store,
    };
    work(&Env {
        db: &app.state.db,
        vault,
        api: api.as_ref(),
    })
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

/// `text` with every copy of `token` blanked out: the last guard if a
/// provider echoes the token.
pub(crate) fn scrub(text: &str, token: &str) -> String {
    if token.is_empty() {
        return text.to_string();
    }
    text.replace(token, "[redacted]")
}

/// Wraps pasted text as a token, or says why it cannot be one.
pub(crate) fn token(text: &str) -> CmdResult<Token> {
    Token::new(text.trim().to_string()).map_err(|e| invalid(e.to_string()))
}

/// The outcome of a check, in words. `now_ms` decides whether the expiry
/// is near.
pub(crate) fn outcome(result: Result<TokenCheck, PError>, raw: &str, now_ms: i64) -> CheckOutcome {
    match result {
        Ok(check) => {
            let owner = scrub(&check.owner, raw);
            let missing: Vec<String> = check.missing.iter().map(|m| scrub(m, raw)).collect();
            let mut sentence = format!("The token works for {owner}.");
            if !missing.is_empty() {
                sentence.push_str(&format!(
                    " It lacks {}: add them on the provider's token page, or some data stays unavailable.",
                    missing.join(", ")
                ));
            }
            if let Some(expires) = check.expires_at_ms {
                let days = (expires - now_ms).div_euclid(86_400_000);
                if days < 0 {
                    sentence.push_str(" It has expired.");
                } else if days < 14 {
                    sentence.push_str(&format!(" It expires in {days} days."));
                }
            }
            CheckOutcome::Accepted {
                owner,
                expires_at_ms: check.expires_at_ms,
                missing,
                sentence,
            }
        }
        Err(PError::ConnectAgain) => CheckOutcome::ConnectAgain {
            sentence: CONNECT_AGAIN.into(),
        },
        Err(error) => CheckOutcome::Refused {
            sentence: scrub(&error.to_string(), raw),
        },
    }
}

/// The view of a stored row.
pub(crate) fn view(record: ConnectionRecord) -> ConnectionView {
    let provider = ProviderKind::parse(&record.provider).unwrap_or(ProviderKind::Vercel);
    let note = record.note.clone().unwrap_or_default();
    let (state, sentence) = match record.outcome.as_deref() {
        Some("ok") => (
            ConnectionState::Ok,
            format!("Connected to {}.", provider.label()),
        ),
        Some("connect_again") => (ConnectionState::ConnectAgain, CONNECT_AGAIN.to_string()),
        Some("missing_permission") => (
            ConnectionState::MissingPermission {
                missing: note
                    .split(", ")
                    .filter(|word| !word.is_empty())
                    .map(str::to_string)
                    .collect(),
            },
            format!(
                "The token lacks {note}: add them on the provider's token page and check again."
            ),
        ),
        Some(_) => (
            ConnectionState::Unreachable,
            format!(
                "The last check could not reach {}. {note}",
                provider.label()
            )
            .trim()
            .to_string(),
        ),
        None => (
            ConnectionState::Unchecked,
            "Not checked yet: check the token.".into(),
        ),
    };
    ConnectionView {
        id: record.id,
        provider,
        name: record.name,
        scope: record.scope,
        created_at: record.created_at,
        checked_at: record.checked_at,
        state,
        sentence,
    }
}

/// The stored outcome and note of a check that did not fail.
fn stored(outcome: &CheckOutcome) -> (&'static str, Option<String>) {
    match outcome {
        CheckOutcome::Accepted { missing, .. } if missing.is_empty() => ("ok", None),
        CheckOutcome::Accepted { missing, .. } => ("missing_permission", Some(missing.join(", "))),
        CheckOutcome::ConnectAgain { .. } => ("connect_again", None),
        CheckOutcome::Refused { sentence } => ("unreachable", Some(cut(sentence))),
    }
}

/// A note short enough for the table, with what looks like a secret
/// (`crates/secrets`) blanked out first: it is stored in SQLite.
fn cut(text: &str) -> String {
    senvakara_secrets::redact(text).chars().take(400).collect()
}

/// Checks `text` as a token of `provider`. Blocking.
pub(crate) fn check(
    env: &Env<'_>,
    provider: ProviderKind,
    scope: Option<&str>,
    text: &str,
    now_ms: i64,
) -> CmdResult<CheckOutcome> {
    let token = token(text)?;
    let scope = scope.map(str::trim).filter(|s| !s.is_empty());
    Ok(outcome(
        env.api.check(provider, &token, scope),
        text.trim(),
        now_ms,
    ))
}

/// Checks the token, then stores it and the row. A token the provider does
/// not accept is not stored. Blocking.
pub(crate) fn add(
    env: &Env<'_>,
    provider: ProviderKind,
    name: &str,
    scope: Option<&str>,
    text: &str,
    now_ms: i64,
) -> CmdResult<ConnectionView> {
    let checked = check(env, provider, scope, text, now_ms)?;
    match &checked {
        CheckOutcome::Accepted { .. } => {}
        CheckOutcome::ConnectAgain { sentence } | CheckOutcome::Refused { sentence } => {
            return Err(invalid(sentence.clone()))
        }
    }
    let (outcome, note) = stored(&checked);
    let save = ConnectionSave {
        id: new_connection_id(),
        provider: provider.as_str().into(),
        name: name.into(),
        scope: scope.map(str::to_string),
        outcome: outcome.into(),
        note,
    };
    let name = secret_name(&save.id);
    env.vault.put(&name, text.trim())?;
    let added = env.db().add_connection(&save);
    match added {
        Ok(record) => Ok(view(record)),
        Err(error) => {
            // The row was refused (a bad name or scope): leave no orphan.
            if let Err(gone) = env.vault.delete(&name) {
                crate::logging::warn(&format!(
                    "monitoring: an unused provider token stayed in Credential Manager: {}",
                    gone.message
                ));
            }
            Err(db_err("add a connection", error))
        }
    }
}

pub(crate) fn list(env: &Env<'_>) -> CmdResult<Vec<ConnectionView>> {
    let rows = env
        .db()
        .list_connections()
        .map_err(|e| db_err("monitoring", e))?;
    Ok(rows.into_iter().map(view).collect())
}

/// Checks the stored token again and records the outcome. Blocking.
pub(crate) fn recheck(env: &Env<'_>, id: &str, now_ms: i64) -> CmdResult<ConnectionView> {
    let record = env
        .db()
        .get_connection(id)
        .map_err(|e| db_err("monitoring", e))?;
    let provider = ProviderKind::parse(&record.provider)
        .ok_or_else(|| invalid("This connection names a provider this app does not know."))?;
    let (outcome, note) = match env.vault.get(&secret_name(id))? {
        None => ("connect_again", Some(GONE_FROM_STORE.to_string())),
        Some(text) => {
            let checked = check(env, provider, record.scope.as_deref(), &text, now_ms)?;
            stored(&checked)
        }
    };
    let updated = env
        .db()
        .set_connection_outcome(id, outcome, note.as_deref())
        .map_err(|e| db_err("monitoring", e))?;
    Ok(view(updated))
}

/// Replaces the token of a connection with a new one that the provider
/// accepts; a refused token leaves the old one in place. Blocking.
pub(crate) fn reconnect(
    env: &Env<'_>,
    id: &str,
    text: &str,
    now_ms: i64,
) -> CmdResult<ConnectionView> {
    let record = env
        .db()
        .get_connection(id)
        .map_err(|e| db_err("monitoring", e))?;
    let provider = ProviderKind::parse(&record.provider)
        .ok_or_else(|| invalid("This connection names a provider this app does not know."))?;
    let checked = check(env, provider, record.scope.as_deref(), text, now_ms)?;
    if let CheckOutcome::ConnectAgain { sentence } | CheckOutcome::Refused { sentence } = &checked {
        return Err(invalid(sentence.clone()));
    }
    env.vault.put(&secret_name(id), text.trim())?;
    let (outcome, note) = stored(&checked);
    let updated = env
        .db()
        .set_connection_outcome(id, outcome, note.as_deref())
        .map_err(|e| db_err("monitoring", e))?;
    Ok(view(updated))
}

/// Deletes the token, then the row. When the credential store refuses,
/// the row stays and the error says so, so no token is left without a
/// connection that names it.
pub(crate) fn remove(env: &Env<'_>, id: &str) -> CmdResult<()> {
    match env.db().get_connection(id) {
        Ok(_) => {}
        Err(StorageError::NotFound(_)) => return Ok(()),
        Err(error) => return Err(db_err("monitoring", error)),
    }
    env.vault.delete(&secret_name(id)).map_err(|error| {
        CoreError::new(
            error.code,
            format!(
                "The token could not be deleted from Credential Manager, so the connection stays. Try again. ({})",
                error.message
            ),
        )
    })?;
    env.db()
        .delete_connection(id)
        .map_err(|e| db_err("remove a connection", e))
}

/// Marks a connection as needing a new token after a call was refused.
pub(crate) fn mark_connect_again(env: &Env<'_>, id: &str) {
    if let Err(error) = env.db().set_connection_outcome(id, "connect_again", None) {
        crate::logging::warn(&format!("monitoring: connection state not saved: {error}"));
    }
}

/// Milliseconds since 1970 now.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

impl App {
    /// What to tick when creating a token for `provider`.
    pub fn monitoring_connection_permissions(
        &self,
        provider: ProviderKind,
    ) -> &'static ProviderPermissions {
        permissions(provider)
    }

    /// Checks a pasted token without saving it. A refused token is an
    /// outcome, not an error.
    pub async fn monitoring_connection_check(
        self: &Arc<Self>,
        provider: ProviderKind,
        scope: Option<String>,
        token: String,
    ) -> CmdResult<CheckOutcome> {
        let token = Zeroizing::new(token);
        let app = self.clone();
        self.blocking(move || {
            with_env(&app, |env| {
                check(env, provider, scope.as_deref(), &token, now_ms())
            })
        })
        .await
    }

    /// Checks the token, then keeps it in Credential Manager and the
    /// connection in the database. Fails with the check's sentence when
    /// the provider does not accept the token.
    pub async fn monitoring_connection_add(
        self: &Arc<Self>,
        provider: ProviderKind,
        name: String,
        scope: Option<String>,
        token: String,
    ) -> CmdResult<ConnectionView> {
        let token = Zeroizing::new(token);
        let app = self.clone();
        self.blocking(move || {
            with_env(&app, |env| {
                add(env, provider, &name, scope.as_deref(), &token, now_ms())
            })
        })
        .await
    }

    pub fn monitoring_connections(&self) -> CmdResult<Vec<ConnectionView>> {
        with_env(self, list)
    }

    /// Checks the stored token again.
    pub async fn monitoring_connection_recheck(
        self: &Arc<Self>,
        id: String,
    ) -> CmdResult<ConnectionView> {
        let app = self.clone();
        self.blocking(move || {
            app.monitor.service.providers.cache.clear();
            with_env(&app, |env| recheck(env, &id, now_ms()))
        })
        .await
    }

    /// Connect again: replaces the token after the provider accepted the
    /// new one.
    pub async fn monitoring_connection_reconnect(
        self: &Arc<Self>,
        id: String,
        token: String,
    ) -> CmdResult<ConnectionView> {
        let token = Zeroizing::new(token);
        let app = self.clone();
        self.blocking(move || {
            app.monitor.service.providers.cache.clear();
            with_env(&app, |env| reconnect(env, &id, &token, now_ms()))
        })
        .await
    }

    /// Deletes the token from Credential Manager, then the connection.
    pub async fn monitoring_connection_remove(self: &Arc<Self>, id: String) -> CmdResult<()> {
        let app = self.clone();
        self.blocking(move || {
            app.monitor.service.providers.cache.clear();
            with_env(&app, |env| remove(env, &id))
        })
        .await
    }
}
