//! Signing in to GitHub through the GitHub App device flow, the signed-in
//! account as the UI shows it, signing out, and the repositories the account
//! reaches (ADR-032, point 2). The UI owns the waiting between polls: nothing
//! here sleeps or loops. Every function is blocking and runs on the blocking
//! pool.

use super::errors::ends_signin;
use super::registration::{install_url, require_client_id};
use super::token::{
    account_token, forget, newest, now_unix, remove_account, store_pair, with_env, Env, FreshTokens,
};
use super::{client, github_err, Pending, TokenKind};
use crate::state::{db_err, CmdResult};
use crate::App;
use senvakara_adapters_github::{Poll, Repo, User};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_storage::{GithubAccountRecord, GithubAccountSave};

/// Installations whose repositories are listed at most; each is one or more
/// requests.
const MAX_INSTALLATIONS: usize = 20;
/// Repositories listed at most, over every installation.
const MAX_REPOS: usize = 1000;

/// A sign-in waiting for the user: show `user_code`, open
/// `verification_uri`, and poll with `id` every `interval_secs` until
/// `expires_in_secs` have passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubSignIn {
    /// Opaque handle of this sign-in; the device code stays in the backend.
    pub id: String,
    /// Eight letters and digits with a hyphen, such as `WDJB-MJHT`.
    pub user_code: String,
    /// Always `https://github.com/login/device`.
    pub verification_uri: String,
    pub expires_in_secs: u64,
    pub interval_secs: u64,
}

/// The answer to one poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubSignInPoll {
    /// The user has not entered the code yet; poll again after this wait.
    Pending { interval_secs: u64 },
    /// The user approved; the account is saved.
    Done(GithubAccountView),
}

/// The signed-in GitHub account as the UI shows it. Never holds a token or a
/// credential reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubAccountView {
    pub id: String,
    /// The GitHub login, such as `octocat`.
    pub login: String,
    /// UNIX seconds after which the sign-in ends and the user must sign in
    /// again (the refresh token's expiry); `None` when it does not expire.
    pub signed_in_until: Option<u64>,
    /// Where the user installs the GitHub App on repositories; `None` while
    /// the App's slug is not set in this build.
    pub install_url: Option<String>,
}

/// A repository the signed-in account reaches through the GitHub App, for a
/// repository picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubRepoChoice {
    /// `owner/name`.
    pub full_name: String,
    pub private: bool,
    pub default_branch: String,
}

fn view(account: &GithubAccountRecord) -> GithubAccountView {
    let tokens = &account.tokens;
    GithubAccountView {
        id: account.id.clone(),
        login: account.login.clone(),
        signed_in_until: if tokens.refresh_ref.is_some() {
            tokens.refresh_expires_at
        } else {
            tokens.expires_at
        },
        install_url: install_url(),
    }
}

/// Starts a sign-in: asks GitHub for a user code and keeps the device code
/// under a new handle, dropping any sign-in still waiting.
pub(crate) fn signin_start(app: &App) -> CmdResult<GithubSignIn> {
    let client_id = require_client_id()?;
    let code = client()
        .device_code(client_id)
        .map_err(|e| github_err(e, TokenKind::Account, ""))?;
    let shown = GithubSignIn {
        id: uuid::Uuid::new_v4().to_string(),
        user_code: code.user_code.clone(),
        verification_uri: code.verification_uri.clone(),
        expires_in_secs: code.expires_in_secs,
        interval_secs: code.interval_secs,
    };
    *app.github.pending.lock().unwrap() = Some(Pending {
        id: shown.id.clone(),
        code,
    });
    Ok(shown)
}

/// Asks GitHub once whether the user approved sign-in `id`. On approval the
/// account is saved and the handle dropped; a final refusal drops the handle
/// too, while a network failure keeps it for the next poll.
pub(crate) fn signin_poll(app: &App, id: &str) -> CmdResult<GithubSignInPoll> {
    let client_id = require_client_id()?;
    let mut slot = app.github.pending.lock().unwrap();
    let Some(pending) = slot.as_mut().filter(|pending| pending.id == id) else {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            "This GitHub sign-in is no longer waiting. Start the sign-in again.",
        ));
    };
    let tokens = match client().poll_device(client_id, &mut pending.code) {
        Ok(Poll::Pending { interval_secs }) => {
            return Ok(GithubSignInPoll::Pending { interval_secs })
        }
        Ok(Poll::Done(tokens)) => tokens,
        Err(error) => {
            if ends_signin(&error) {
                *slot = None;
            }
            return Err(github_err(error, TokenKind::Account, ""));
        }
    };
    *slot = None;
    drop(slot);
    let tokens = FreshTokens::from(tokens);
    let user = client()
        .user(&tokens.access)
        .map_err(|e| github_err(e, TokenKind::Account, &tokens.access))?;
    let account = with_env(app, |env| store_signin(env, tokens, &user, now_unix()))?;
    Ok(GithubSignInPoll::Done(view(&account)))
}

/// Drops sign-in `id` if it is still waiting; anything else is left alone.
pub(crate) fn signin_cancel(app: &App, id: &str) {
    let mut slot = app.github.pending.lock().unwrap();
    if slot.as_ref().is_some_and(|pending| pending.id == id) {
        *slot = None;
    }
}

/// Saves a finished sign-in: both tokens into Credential Manager, then the
/// row. A failure on the way deletes what was put, so no secret is left
/// behind; the secrets of a replaced sign-in are deleted afterwards.
///
/// The app keeps one GitHub account today (ADR-032): any other account is
/// signed out here. This is the one place to change when several accounts
/// are allowed.
pub(super) fn store_signin(
    env: &Env<'_>,
    tokens: FreshTokens,
    user: &User,
    now: u64,
) -> CmdResult<GithubAccountRecord> {
    let _guard = env.lock();
    let refs = store_pair(env, &tokens, now)?;
    let saved = env.db().upsert_github_account(&GithubAccountSave {
        login: user.login.clone(),
        user_id: user.id,
        tokens: refs.clone(),
    });
    let (account, replaced) = match saved {
        Ok(saved) => saved,
        Err(error) => {
            forget(env, refs.refs());
            return Err(db_err("save the GitHub account", error));
        }
    };
    if let Some(replaced) = replaced {
        forget(env, replaced.refs());
    }
    let others = env
        .db()
        .list_github_accounts()
        .map_err(|e| db_err("read the GitHub accounts", e))?;
    for other in others.iter().filter(|other| other.id != account.id) {
        remove_account(env, &other.id)?;
    }
    Ok(account)
}

/// The signed-in account, without asking GitHub; `None` when signed out.
pub(crate) fn account_view(app: &App) -> CmdResult<Option<GithubAccountView>> {
    let accounts = app
        .state
        .db
        .lock()
        .unwrap()
        .list_github_accounts()
        .map_err(|e| db_err("read the GitHub account", e))?;
    Ok(accounts.first().map(view))
}

/// Signs every account out: deletes both secrets of each, then its row.
/// Secrets that are already gone are fine. Revoking the authorization on
/// GitHub is the user's step.
pub(crate) fn sign_out(app: &App) -> CmdResult<()> {
    with_env(app, sign_out_all)
}

pub(super) fn sign_out_all(env: &Env<'_>) -> CmdResult<()> {
    let _guard = env.lock();
    while let Some(account) = newest(env)? {
        remove_account(env, &account.id)?;
    }
    Ok(())
}

/// The repositories the signed-in account reaches through the GitHub App's
/// installations, sorted by name, bounded by [`MAX_INSTALLATIONS`] and
/// [`MAX_REPOS`].
pub(crate) fn repositories(app: &App) -> CmdResult<Vec<GithubRepoChoice>> {
    let token = with_env(app, |env| account_token(env, now_unix()))?.ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unauthenticated,
            "Sign in to GitHub first: the repository list comes from the GitHub App's installations.",
        )
    })?;
    let installations = client()
        .installations(token.as_str())
        .map_err(|e| token.error(e))?;
    let mut repos = Vec::new();
    for installation in installations.iter().take(MAX_INSTALLATIONS) {
        if repos.len() >= MAX_REPOS {
            break;
        }
        let list = client()
            .installation_repos(token.as_str(), installation.id)
            .map_err(|e| token.error(e))?;
        repos.extend(list);
    }
    Ok(repo_choices(repos))
}

/// Repositories as picker rows: sorted by name ignoring case, each once, at
/// most [`MAX_REPOS`].
fn repo_choices(repos: Vec<Repo>) -> Vec<GithubRepoChoice> {
    let mut choices: Vec<GithubRepoChoice> = repos
        .into_iter()
        .map(|repo| GithubRepoChoice {
            full_name: repo.full_name,
            private: repo.private,
            default_branch: repo.default_branch,
        })
        .collect();
    choices.sort_by_key(|choice| choice.full_name.to_lowercase());
    choices.dedup_by(|a, b| a.full_name.eq_ignore_ascii_case(&b.full_name));
    choices.truncate(MAX_REPOS);
    choices
}

#[cfg(test)]
mod tests;
