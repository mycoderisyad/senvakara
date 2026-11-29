//! The one answer to "which GitHub token does this call use" (ADR-032, point
//! 2), and the one place that refreshes the signed-in account's token.
//!
//! A repository node with a stored personal access token uses that token;
//! otherwise the call uses the GitHub account the app signed in to. Every
//! change to an account's tokens (a finished sign-in, a refresh, a sign-out)
//! happens under [`Accounts::lock`](super::Accounts), so two callers can
//! never both spend the same refresh token: the second one waits, reads the
//! row again and finds the fresh pair. Blocking: everything here runs on the
//! blocking pool.

use super::registration::{client_id, not_set_up};
use super::{client, github_err, TokenKind};
use crate::state::{db_err, to_core, CmdResult};
use crate::App;
use senvakara_adapters_github::{expires_at, needs_refresh, Client, Error as GhError, Tokens};
use senvakara_adapters_ssh::Secret;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_secrets::SecretStore;
use senvakara_storage::{Db, GithubAccountRecord, GithubTokenRefs, StorageError};
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// Where a token comes from, so messages and run logs can name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TokenSource {
    /// The GitHub account the app signed in to.
    Account { login: String },
    /// The personal access token stored in the repository node.
    Personal,
}

/// A GitHub token ready for one call. The text is wiped when dropped and
/// never printed by `Debug`; run steps still `ctx.mask` it.
pub(crate) struct GithubToken {
    source: TokenSource,
    secret: Secret,
}

impl GithubToken {
    pub(crate) fn as_str(&self) -> &str {
        self.secret.as_str()
    }

    pub(crate) fn source(&self) -> &TokenSource {
        &self.source
    }

    pub(crate) fn kind(&self) -> TokenKind {
        match self.source {
            TokenSource::Account { .. } => TokenKind::Account,
            TokenSource::Personal => TokenKind::Personal,
        }
    }

    /// A GitHub error from a call made with this token, as a sentence that
    /// fits where the token came from.
    pub(crate) fn error(&self, error: GhError) -> CoreError {
        github_err(error, self.kind(), self.as_str())
    }
}

impl fmt::Debug for GithubToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GithubToken")
            .field("source", &self.source)
            .field("secret", &"[redacted]")
            .finish()
    }
}

/// A token pair GitHub just handed over, already in wiping strings.
pub(super) struct FreshTokens {
    pub access: Secret,
    pub refresh: Option<Secret>,
    pub expires_in_secs: Option<u64>,
    pub refresh_expires_in_secs: Option<u64>,
}

impl From<Tokens> for FreshTokens {
    fn from(tokens: Tokens) -> FreshTokens {
        let Tokens {
            access,
            refresh,
            expires_in_secs,
            refresh_expires_in_secs,
        } = tokens;
        FreshTokens {
            access: Secret::new(access),
            refresh: refresh.map(Secret::new),
            expires_in_secs,
            refresh_expires_in_secs,
        }
    }
}

/// The credential store as the token source sees it; a seam for the tests.
pub(super) trait Vault: Send + Sync {
    fn put(&self, value: &str) -> CmdResult<String>;
    /// `None` when the entry is gone.
    fn get(&self, reference: &str) -> CmdResult<Option<Secret>>;
    /// Deleting an entry that is gone is fine.
    fn delete(&self, reference: &str) -> CmdResult<()>;
}

/// The refresh call as the token source sees it; a seam for the tests.
pub(super) trait Refresher: Send + Sync {
    fn refresh(&self, client_id: &str, refresh_token: &str) -> Result<Tokens, GhError>;
}

impl Refresher for Client {
    fn refresh(&self, client_id: &str, refresh_token: &str) -> Result<Tokens, GhError> {
        Client::refresh(self, client_id, refresh_token)
    }
}

/// Credential Manager, or an error on every call when it is unavailable.
struct StoreVault<'a>(Option<&'a SecretStore>);

impl StoreVault<'_> {
    fn store(&self) -> CmdResult<&SecretStore> {
        self.0.ok_or_else(|| {
            CoreError::new(
                ErrorCode::UnsupportedCapability,
                "credential store unavailable",
            )
        })
    }
}

impl Vault for StoreVault<'_> {
    fn put(&self, value: &str) -> CmdResult<String> {
        self.store()?
            .put(value)
            .map_err(|e| to_core("save a GitHub token", e.into()))
    }

    fn get(&self, reference: &str) -> CmdResult<Option<Secret>> {
        Ok(self
            .store()?
            .get(reference)
            .map_err(|e| to_core("read a GitHub token", e.into()))?
            .map(Secret::new))
    }

    fn delete(&self, reference: &str) -> CmdResult<()> {
        self.store()?
            .delete(reference)
            .map_err(|e| to_core("delete a GitHub token", e.into()))
    }
}

/// Everything the account functions touch, so tests can swap the store, the
/// client and the client ID.
pub(super) struct Env<'a> {
    pub db: &'a Mutex<Db>,
    pub vault: &'a dyn Vault,
    pub api: &'a dyn Refresher,
    /// The account lock, see the module docs.
    pub lock: &'a Mutex<()>,
    pub client_id: Option<&'a str>,
}

impl Env<'_> {
    /// Takes the account lock. It guards no data of its own, so a panic
    /// elsewhere leaves nothing to repair.
    pub fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn db(&self) -> MutexGuard<'_, Db> {
        self.db.lock().unwrap()
    }
}

/// Runs `work` with the app's database, Credential Manager, client and
/// account lock.
pub(super) fn with_env<T>(app: &App, work: impl FnOnce(&Env<'_>) -> CmdResult<T>) -> CmdResult<T> {
    let vault = StoreVault(app.state.secrets.as_ref());
    work(&Env {
        db: &app.state.db,
        vault: &vault,
        api: client(),
        lock: &app.github.lock,
        client_id: client_id(),
    })
}

pub(super) fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// The token a GitHub call for a repository node uses: the node's personal
/// access token behind `personal_ref` when it has one, else the signed-in
/// account's token, refreshed first when it is about to expire. Blocking.
pub(crate) fn token_for(app: &App, personal_ref: Option<&str>) -> CmdResult<GithubToken> {
    with_env(app, |env| resolve(env, personal_ref, now_unix()))
}

pub(super) fn resolve(
    env: &Env<'_>,
    personal_ref: Option<&str>,
    now: u64,
) -> CmdResult<GithubToken> {
    if let Some(reference) = personal_ref {
        return personal(env, reference);
    }
    account_token(env, now)?.ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unauthenticated,
            "Sign in to GitHub (Repository section of the node) or store a personal access token in the node.",
        )
    })
}

fn personal(env: &Env<'_>, reference: &str) -> CmdResult<GithubToken> {
    let secret = env.vault.get(reference)?.ok_or_else(|| {
        CoreError::new(
            ErrorCode::InvalidInput,
            "The personal access token of the GitHub repository node is no longer in Credential Manager. Store it in the node again.",
        )
    })?;
    Ok(GithubToken {
        source: TokenSource::Personal,
        secret,
    })
}

/// The signed-in account's token, refreshed when fewer than five minutes of
/// it remain; `None` when no account is signed in. The whole read happens
/// under the account lock, so it never picks up a pair a refresh is about to
/// delete.
pub(super) fn account_token(env: &Env<'_>, now: u64) -> CmdResult<Option<GithubToken>> {
    let _guard = env.lock();
    let Some(account) = newest(env)? else {
        return Ok(None);
    };
    match &account.tokens.refresh_ref {
        Some(refresh_ref) if needs_refresh(now, account.tokens.expires_at) => {
            refresh(env, &account, refresh_ref, now).map(Some)
        }
        // Without a refresh token an expired token is still tried: GitHub's
        // 401 then says to sign in again.
        _ => read_access(env, &account).map(Some),
    }
}

/// The account the app uses: today the one most recently added.
pub(super) fn newest(env: &Env<'_>) -> CmdResult<Option<GithubAccountRecord>> {
    Ok(env
        .db()
        .list_github_accounts()
        .map_err(|e| db_err("read the GitHub account", e))?
        .into_iter()
        .next())
}

fn read_access(env: &Env<'_>, account: &GithubAccountRecord) -> CmdResult<GithubToken> {
    match env.vault.get(&account.tokens.access_ref)? {
        Some(secret) => Ok(GithubToken {
            source: TokenSource::Account {
                login: account.login.clone(),
            },
            secret,
        }),
        None => Err(gone_from_store(env, account)),
    }
}

/// The saved sign-in lost a secret (removed by hand from Credential
/// Manager): it cannot be used any more, so it is signed out.
fn gone_from_store(env: &Env<'_>, account: &GithubAccountRecord) -> CoreError {
    signed_out_quietly(env, &account.id);
    CoreError::new(
        ErrorCode::Unauthenticated,
        "The saved GitHub sign-in is no longer in Credential Manager. Sign in to GitHub again (Repository section of the node).",
    )
}

/// Exchanges the refresh token for a new pair. Call with the account lock
/// held.
///
/// Order, to keep the unsafe window small: GitHub invalidates the old pair
/// the moment it answers, so the new pair is put into Credential Manager at
/// once, then the row is pointed at it in one statement, and only then are
/// the old secrets deleted. If the app dies between GitHub's answer and the
/// row update, the row still names the old, now dead pair (and the new
/// secrets are orphaned): the next refresh is refused with `SignInAgain`, the
/// account is signed out and the user is told to sign in again. The outcome
/// is never a broken state, only a sign-in to repeat.
fn refresh(
    env: &Env<'_>,
    account: &GithubAccountRecord,
    refresh_ref: &str,
    now: u64,
) -> CmdResult<GithubToken> {
    let client_id = env.client_id.ok_or_else(not_set_up)?;
    let Some(refresh_token) = env.vault.get(refresh_ref)? else {
        return Err(gone_from_store(env, account));
    };
    let tokens = match env.api.refresh(client_id, &refresh_token) {
        Ok(tokens) => FreshTokens::from(tokens),
        Err(GhError::SignInAgain(code)) => {
            // GitHub will never take this refresh token again: show the
            // signed-out state instead of failing the same way on every call.
            signed_out_quietly(env, &account.id);
            return Err(github_err(
                GhError::SignInAgain(code),
                TokenKind::Account,
                &refresh_token,
            ));
        }
        // A network failure or a rate limit may pass; the pair is still good.
        Err(error) => return Err(github_err(error, TokenKind::Account, &refresh_token)),
    };
    let refs = match store_pair(env, &tokens, now) {
        Ok(refs) => refs,
        Err(error) => {
            // The old pair is dead and the new one could not be kept.
            signed_out_quietly(env, &account.id);
            return Err(error);
        }
    };
    let updated = env.db().update_github_tokens(&account.id, &refs);
    match updated {
        Ok(old) => forget(env, old.refs()),
        Err(error) => {
            forget(env, refs.refs());
            signed_out_quietly(env, &account.id);
            return Err(db_err("save the refreshed GitHub sign-in", error));
        }
    }
    Ok(GithubToken {
        source: TokenSource::Account {
            login: account.login.clone(),
        },
        secret: tokens.access,
    })
}

/// Puts a new pair into Credential Manager and returns its references and
/// expiries. When the second put fails the first is deleted again, so a
/// failure leaves no orphan.
pub(super) fn store_pair(
    env: &Env<'_>,
    tokens: &FreshTokens,
    now: u64,
) -> CmdResult<GithubTokenRefs> {
    let access_ref = env.vault.put(&tokens.access)?;
    let refresh_ref = match &tokens.refresh {
        Some(refresh) => match env.vault.put(refresh) {
            Ok(reference) => Some(reference),
            Err(error) => {
                forget(env, [access_ref.as_str()]);
                return Err(error);
            }
        },
        None => None,
    };
    Ok(GithubTokenRefs {
        access_ref,
        refresh_ref,
        expires_at: expires_at(now, tokens.expires_in_secs),
        refresh_expires_at: tokens
            .refresh
            .as_ref()
            .and(expires_at(now, tokens.refresh_expires_in_secs)),
    })
}

/// Deletes secrets that nothing points at any more. Best effort: a failure
/// is logged (never the reference's secret) and leaves an unused entry.
pub(super) fn forget<'r>(env: &Env<'_>, refs: impl IntoIterator<Item = &'r str>) {
    for reference in refs {
        if let Err(error) = env.vault.delete(reference) {
            crate::logging::warn(&format!(
                "github: an unused token stayed in Credential Manager: {}",
                error.message
            ));
        }
    }
}

/// Signs one account out: its secrets first, then its row, so a failure
/// leaves the row to retry with rather than an orphaned secret. An account
/// that is already gone is fine. Call with the account lock held.
pub(super) fn remove_account(env: &Env<'_>, id: &str) -> CmdResult<()> {
    let account = match env.db().get_github_account(id) {
        Ok(account) => account,
        Err(StorageError::NotFound(_)) => return Ok(()),
        Err(error) => return Err(db_err("read the GitHub account", error)),
    };
    for reference in account.tokens.refs() {
        env.vault.delete(reference)?;
    }
    env.db()
        .delete_github_account(id)
        .map_err(|e| db_err("remove the GitHub account", e))?;
    Ok(())
}

/// [`remove_account`] where the caller is already failing with a better
/// sentence: a failure here is only logged.
fn signed_out_quietly(env: &Env<'_>, id: &str) {
    if let Err(error) = remove_account(env, id) {
        crate::logging::warn(&format!(
            "github: could not sign out the ended account: {}",
            error.message
        ));
    }
}

#[cfg(test)]
pub(super) mod tests;
