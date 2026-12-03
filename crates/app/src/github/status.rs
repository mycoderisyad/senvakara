//! What the canvas shows on a GitHub repository card (WF-IMPL-17): the
//! newest commit of the branch and the newest GitHub Actions run of it. Asked
//! for only when the UI decides to (ADR-032: opening a workflow, after a run,
//! Refresh, Watch rounds); nothing is cached here beyond the client's ETags.

use super::{client, short_sha, token_for, RepoNode, TokenKind};
use crate::state::{db_err, CmdResult};
use crate::workflows::catalog;
use crate::App;
use senvakara_adapters_github::{Error as GhError, Run, RunState};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::{check_params, load_graph, Executor, Health, HealthState};
use std::sync::Arc;

/// Shown when a personal access token may read the repository but not its
/// Actions runs.
const ACTIONS_HIDDEN: &str =
    "The token cannot read GitHub Actions runs: give it the Actions: read permission to see CI results.";
/// The same for the signed-in account: the GitHub App lacks the permission.
const ACTIONS_HIDDEN_APP: &str =
    "The GitHub App cannot read GitHub Actions runs here: accept its Actions: read permission on GitHub to see CI results.";

/// The newest commit of a repository node's branch and its CI state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoStatus {
    /// `owner/name`.
    pub repo: String,
    pub branch: String,
    /// The full commit id.
    pub sha: String,
    /// First line of the commit message.
    pub message: String,
    /// When the commit was authored, as GitHub sent it (ISO 8601).
    pub date: Option<String>,
    pub checks: RepoChecks,
}

/// The newest GitHub Actions run of the branch; `name` is the workflow's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoChecks {
    /// The branch has no Actions runs.
    None,
    Queued {
        name: String,
    },
    Running {
        name: String,
    },
    Passed {
        name: String,
    },
    /// Finished without success; `conclusion` is GitHub's word for it, such
    /// as `failure`, `cancelled` or `timed_out`.
    Failed {
        name: String,
        conclusion: String,
    },
    /// The state could not be read; `detail` is a sentence saying why.
    Unknown {
        detail: String,
    },
}

/// The checks shown for the newest run of a branch, `None` when it has none.
pub fn repo_checks(run: Option<&Run>) -> RepoChecks {
    let Some(run) = run else {
        return RepoChecks::None;
    };
    let name = run.name.clone();
    match &run.state {
        RunState::Queued => RepoChecks::Queued { name },
        RunState::Running => RepoChecks::Running { name },
        RunState::Passed => RepoChecks::Passed { name },
        RunState::Failed(conclusion) => RepoChecks::Failed {
            name,
            conclusion: conclusion.clone(),
        },
        RunState::Other(status) => RepoChecks::Unknown {
            detail: format!("GitHub reports the run {name} as {status}."),
        },
    }
}

/// The card state of a repository node, in the words and marks service
/// cards use: passed or no CI is Running, a run that has not finished is
/// Degraded, a failed run is Stopped. The detail is one line, such as
/// `main at 1a2b3c4 · CI passed (build)`.
pub fn repo_health(status: &RepoStatus) -> Health {
    let (state, ci) = match &status.checks {
        RepoChecks::None => (HealthState::Running, "no CI runs".to_string()),
        RepoChecks::Queued { name } => (HealthState::Degraded, format!("CI queued ({name})")),
        RepoChecks::Running { name } => (HealthState::Degraded, format!("CI running ({name})")),
        RepoChecks::Passed { name } => (HealthState::Running, format!("CI passed ({name})")),
        RepoChecks::Failed { name, conclusion } => (
            HealthState::Stopped,
            format!("CI failed: {conclusion} ({name})"),
        ),
        RepoChecks::Unknown { detail } => (HealthState::Unknown, format!("CI unknown: {detail}")),
    };
    Health {
        state,
        detail: format!("{} at {} · {ci}", status.branch, short_sha(&status.sha)),
        reason: None,
    }
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

/// Asks GitHub for the status of the GitHub repository node `node_id` of a
/// saved workflow. Only that node's settings must check out, so a draft with
/// other problems still shows its status. A token that may not read Actions
/// still gets the commit, with [`RepoChecks::Unknown`].
pub(crate) async fn workflow_repo_status(
    app: &Arc<App>,
    workflow_id: String,
    node_id: String,
) -> CmdResult<RepoStatus> {
    let record = app
        .state
        .db
        .lock()
        .unwrap()
        .get_workflow(&workflow_id)
        .map_err(|e| db_err("workflow", e))?;
    let graph = load_graph(record.graph)
        .map_err(|e| invalid(format!("this workflow could not be read: {e}")))?;
    let node = graph
        .node(&node_id)
        .ok_or_else(|| invalid("this node is not in the workflow"))?;
    let module = catalog()
        .get(&node.module)
        .filter(|m| m.manifest.executor == Executor::Github)
        .ok_or_else(|| invalid("this node is not a GitHub repository node"))?;
    let values = check_params(&module.manifest.params, &node.params).map_err(|problem| {
        invalid(format!(
            "The GitHub repository node is not set up yet: {problem}."
        ))
    })?;
    let repo = RepoNode::from_params(&values)?;
    let owner = app.clone();
    app.blocking(move || {
        let token = token_for(&owner, repo.token_ref.as_deref())?;
        let commit = client()
            .head(token.as_str(), &repo.name, &repo.branch)
            .map_err(|e| token.error(e))?;
        let checks = match client().latest_run(token.as_str(), &repo.name, &repo.branch) {
            Ok(run) => repo_checks(run.as_ref()),
            Err(GhError::Forbidden(_) | GhError::NotFound) => RepoChecks::Unknown {
                detail: match token.kind() {
                    TokenKind::Account => ACTIONS_HIDDEN_APP,
                    TokenKind::Personal => ACTIONS_HIDDEN,
                }
                .into(),
            },
            Err(error) => return Err(token.error(error)),
        };
        Ok(RepoStatus {
            repo: repo.name.to_string(),
            branch: repo.branch,
            sha: commit.sha,
            message: commit.message,
            date: commit.date,
            checks,
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(state: RunState) -> Run {
        Run {
            name: "build".into(),
            state,
            url: String::new(),
        }
    }

    fn status(checks: RepoChecks) -> RepoStatus {
        RepoStatus {
            repo: "octo-org/shop-api".into(),
            branch: "main".into(),
            sha: "1a2b3c4d5e6f7a8b9c0d1a2b3c4d5e6f7a8b9c0d".into(),
            message: "Fix the login page".into(),
            date: None,
            checks,
        }
    }

    #[test]
    fn each_run_state_becomes_its_checks() {
        let name = || "build".to_string();
        assert_eq!(repo_checks(None), RepoChecks::None);
        assert_eq!(
            repo_checks(Some(&run(RunState::Queued))),
            RepoChecks::Queued { name: name() }
        );
        assert_eq!(
            repo_checks(Some(&run(RunState::Running))),
            RepoChecks::Running { name: name() }
        );
        assert_eq!(
            repo_checks(Some(&run(RunState::Passed))),
            RepoChecks::Passed { name: name() }
        );
        assert_eq!(
            repo_checks(Some(&run(RunState::Failed("timed_out".into())))),
            RepoChecks::Failed {
                name: name(),
                conclusion: "timed_out".into()
            }
        );
        assert_eq!(
            repo_checks(Some(&run(RunState::Other("waiting".into())))),
            RepoChecks::Unknown {
                detail: "GitHub reports the run build as waiting.".into()
            }
        );
    }

    #[test]
    fn passed_or_no_ci_runs_failed_stops_and_unfinished_is_degraded() {
        let name = || "build".to_string();
        let state = |checks| repo_health(&status(checks)).state;
        assert_eq!(state(RepoChecks::None), HealthState::Running);
        assert_eq!(
            state(RepoChecks::Passed { name: name() }),
            HealthState::Running
        );
        assert_eq!(
            state(RepoChecks::Queued { name: name() }),
            HealthState::Degraded
        );
        assert_eq!(
            state(RepoChecks::Running { name: name() }),
            HealthState::Degraded
        );
        assert_eq!(
            state(RepoChecks::Failed {
                name: name(),
                conclusion: "failure".into()
            }),
            HealthState::Stopped
        );
        assert_eq!(
            state(RepoChecks::Unknown {
                detail: ACTIONS_HIDDEN.into()
            }),
            HealthState::Unknown
        );
    }

    #[test]
    fn the_card_detail_names_branch_short_commit_and_ci() {
        let detail = |checks| repo_health(&status(checks)).detail;
        assert_eq!(
            detail(RepoChecks::Passed {
                name: "build".into()
            }),
            "main at 1a2b3c4 · CI passed (build)"
        );
        assert_eq!(
            detail(RepoChecks::Failed {
                name: "build".into(),
                conclusion: "failure".into()
            }),
            "main at 1a2b3c4 · CI failed: failure (build)"
        );
        assert_eq!(detail(RepoChecks::None), "main at 1a2b3c4 · no CI runs");
        assert!(!detail(RepoChecks::None).contains('\n'));
    }
}
