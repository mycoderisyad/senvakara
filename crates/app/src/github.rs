//! GitHub for Workflows (ADR-032): the one API client the app keeps, the
//! GitHub account the app signs in to through the GitHub App device flow,
//! the settings of a GitHub repository node, the one source of the token a
//! call uses, and GitHub's answers turned into sentences. Every call is
//! blocking and runs on the blocking pool. A token is read from Credential
//! Manager right before a call and dropped (zeroed) after it; it never
//! reaches a log, an error, a host or the database.

mod account;
mod errors;
mod registration;
mod status;
mod token;

pub use account::{GithubAccountView, GithubRepoChoice, GithubSignIn, GithubSignInPoll};
pub use registration::{
    client_id, install_url, CLIENT_ID_ENV, GITHUB_APP_CLIENT_ID, GITHUB_APP_SLUG,
};
pub use senvakara_adapters_github::{Run, RunState};
pub use status::{repo_checks, repo_health, RepoChecks, RepoStatus};

pub(crate) use account::{
    account_view, repositories, sign_out, signin_cancel, signin_poll, signin_start,
};
pub(crate) use errors::github_err;
pub(crate) use status::workflow_repo_status;
#[cfg(test)]
pub(crate) use token::tests::test_token;
pub(crate) use token::{token_for, GithubToken, TokenSource};

use crate::state::CmdResult;
use crate::App;
use senvakara_adapters_github::{check_branch, Client, DeviceCode, Error as GhError, RepoName};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::ParamValue;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

/// The app's one client, made on first use. One for the app's lifetime, so
/// its ETag cache and its rate-limit pause serve every call.
pub(crate) fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(Client::new)
}

/// The GitHub sign-in state the app keeps in memory: the one sign-in waiting
/// for the user, and the lock every change to an account's tokens takes.
#[derive(Default)]
pub struct Accounts {
    /// At most one; starting a new sign-in drops the old one. Held for the
    /// length of a poll, so a cancel waits for the poll in flight.
    pending: Mutex<Option<Pending>>,
    /// Held by a finished sign-in, a refresh, a token read and a sign-out,
    /// so two callers never spend the same refresh token (see `token.rs`).
    lock: Mutex<()>,
}

/// A device-flow sign-in waiting for the user. The device code never leaves
/// the backend; the UI only holds `id`.
struct Pending {
    id: String,
    code: DeviceCode,
}

/// What kind of token a call used, for wording its errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenKind {
    /// The signed-in GitHub account (also used while signing in).
    Account,
    /// A personal access token stored in the repository node.
    Personal,
}

/// The checked settings of a GitHub repository node.
#[derive(Debug, Clone)]
pub(crate) struct RepoNode {
    pub name: RepoName,
    pub branch: String,
    /// Credential Manager reference of the node's personal access token,
    /// never the token; `None` to use the signed-in GitHub account.
    pub token_ref: Option<String>,
}

impl RepoNode {
    /// Reads `repo`, `branch` and `token` from a node's checked values.
    pub(crate) fn from_params(values: &BTreeMap<String, ParamValue>) -> CmdResult<RepoNode> {
        let invalid = |message: String| CoreError::new(ErrorCode::InvalidInput, message);
        let text = |key: &str| match values.get(key) {
            Some(ParamValue::Text(text)) => Some(text.as_str()),
            _ => None,
        };
        let repo = text("repo").ok_or_else(|| {
            invalid("Enter the repository of the GitHub repository node as owner/name.".into())
        })?;
        let name = RepoName::parse(repo).map_err(invalid)?;
        let branch = text("branch").unwrap_or("main").trim().to_string();
        check_branch(&branch).map_err(invalid)?;
        let token_ref = match values.get("token") {
            Some(ParamValue::SecretRef(reference)) => Some(reference.clone()),
            None => None,
            Some(_) => {
                return Err(invalid(
                    "The personal access token of the GitHub repository node was not stored safely. Enter it again in the node.".into(),
                ))
            }
        };
        Ok(RepoNode {
            name,
            branch,
            token_ref,
        })
    }
}

/// The first 7 characters of a commit id, as GitHub shows it.
pub(crate) fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// The token a call for `repo` uses ([`token_for`]), read on the blocking
/// pool.
pub(crate) async fn token(app: &Arc<App>, repo: &RepoNode) -> CmdResult<Arc<GithubToken>> {
    let owner = app.clone();
    let personal = repo.token_ref.clone();
    app.blocking(move || token_for(&owner, personal.as_deref()))
        .await
        .map(Arc::new)
}

/// Runs `work` with the app's client and `token` on the blocking pool; a
/// GitHub error comes back as a sentence the user can act on.
pub(crate) async fn call<T, F>(app: &App, token: &Arc<GithubToken>, work: F) -> CmdResult<T>
where
    T: Send + 'static,
    F: FnOnce(&Client, &str) -> Result<T, GhError> + Send + 'static,
{
    call_with(app, token, work, |error, token| token.error(error)).await
}

/// [`call`] with its own wording for GitHub's errors.
pub(crate) async fn call_with<T, F, M>(
    app: &App,
    token: &Arc<GithubToken>,
    work: F,
    wording: M,
) -> CmdResult<T>
where
    T: Send + 'static,
    F: FnOnce(&Client, &str) -> Result<T, GhError> + Send + 'static,
    M: FnOnce(GhError, &GithubToken) -> CoreError + Send + 'static,
{
    let token = token.clone();
    app.blocking(move || work(client(), token.as_str()).map_err(|e| wording(e, &token)))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_node_needs_a_valid_name_and_takes_an_optional_stored_token() {
        let mut values = BTreeMap::from([
            (
                "repo".to_string(),
                ParamValue::Text("octo-org/shop-api".into()),
            ),
            ("branch".to_string(), ParamValue::Text("release/2.0".into())),
            (
                "token".to_string(),
                ParamValue::SecretRef("secret-1".into()),
            ),
        ]);
        let node = RepoNode::from_params(&values).unwrap();
        assert_eq!(node.name.to_string(), "octo-org/shop-api");
        assert_eq!(node.branch, "release/2.0");
        assert_eq!(node.token_ref.as_deref(), Some("secret-1"));

        // No token: the call uses the signed-in GitHub account.
        values.remove("token");
        assert_eq!(RepoNode::from_params(&values).unwrap().token_ref, None);

        values.insert("token".into(), ParamValue::Text("ghp_plain".into()));
        let error = RepoNode::from_params(&values).unwrap_err();
        assert!(error.message.contains("not stored safely"));

        values.insert("token".into(), ParamValue::SecretRef("secret-1".into()));
        values.insert("repo".into(), ParamValue::Text("not a repo".into()));
        assert_eq!(
            RepoNode::from_params(&values).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }

    #[test]
    fn a_short_sha_is_seven_characters_or_all_there_is() {
        assert_eq!(short_sha("1a2b3c4d5e6f"), "1a2b3c4");
        assert_eq!(short_sha("1a2b"), "1a2b");
    }
}
