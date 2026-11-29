//! GitHub repository nodes on the canvas (WF-IMPL-17, ADR-032): the newest commit of the
//! branch and its newest Actions run, asked from this PC and shown like a checked service but
//! in a repository's words ("CI passed", never "Running"). The answer also goes into the
//! `health` map, so the card's mark, the upstream mark on a Deploy node and the dotted
//! connection follow it with no second path. GitHub is asked only when a workflow opens (for
//! nodes not asked yet), after a run of the workflow, on Refresh and in Watch rounds, and only
//! while the Workflows section is on screen; a failed call is kept as Unknown with its
//! sentence and is not repeated before the next of those. A node may be asked when it names a
//! repository and has a personal access token stored or a GitHub account is signed in (the
//! sign-in itself is in [`account`]).

use std::collections::{HashMap, HashSet};

use senvakara_app::workflow::{Executor, Health, Module, Node};
use senvakara_app::{repo_health, Catalog, RepoChecks, RepoStatus, Workflow};

use super::service::health_mark;

pub mod account;
mod ask;

/// What a status answer belongs to: repository, branch, token reference and the GitHub
/// account it was asked with ("" when a stored token was used or no account was signed in).
/// An answer for other settings, or after signing out or in as someone else, is not shown.
pub type Key = (String, String, String, String);

/// What the last status call of a node returned.
#[derive(Debug, Clone, PartialEq)]
pub enum Seen {
    Status(RepoStatus),
    /// The call failed; the sentence says why and what to do.
    Failed(String),
}

/// A node's last answer, with the settings it was asked for.
pub struct Entry {
    seen: Seen,
    key: Key,
}

/// The Repository section of the inspector, as plain text.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Panel {
    pub tone: &'static str,
    pub state: String,
    pub commit: String,
    pub ci: String,
    pub detail: String,
    /// Why Refresh cannot be pressed ("" when it can).
    pub reason: &'static str,
}

/// Whether a module stands for no machine: a GitHub node, which Senvakara asks from this PC.
pub fn needs_no_machine(module: &Module) -> bool {
    !module.is_anchor() && !module.manifest.executor.needs_target()
}

/// Whether `node` is a GitHub repository node.
pub fn is_repo(catalog: &Catalog, node: &Node) -> bool {
    catalog
        .get(&node.module)
        .is_some_and(|m| m.manifest.executor == Executor::Github)
}

fn text<'a>(node: &'a Node, name: &str) -> &'a str {
    node.params
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
}

/// Whether `node` has a personal access token stored (a Credential Manager reference).
pub fn has_token(node: &Node) -> bool {
    text(node, "token").starts_with("secret-")
}

/// What an answer for `node` belongs to. `account` is the id of the signed-in GitHub
/// account; it counts only for a node without a stored token, which is asked with the token.
pub fn key_of(node: &Node, account: Option<&str>) -> Key {
    let account = account.filter(|_| !has_token(node)).unwrap_or_default();
    (
        text(node, "repo").to_string(),
        text(node, "branch").to_string(),
        text(node, "token").to_string(),
        account.to_string(),
    )
}

/// Whether GitHub may be asked about `node`: the repository is set and a token is stored or
/// a GitHub account is signed in (`signed_in`).
pub fn checkable(catalog: &Catalog, node: &Node, signed_in: bool) -> bool {
    is_repo(catalog, node) && !text(node, "repo").is_empty() && (has_token(node) || signed_in)
}

/// Every node of `wf` that may be asked about, in node order.
pub fn checkable_ids(wf: &Workflow, catalog: &Catalog, signed_in: bool) -> Vec<String> {
    wf.nodes
        .iter()
        .filter(|n| checkable(catalog, n, signed_in))
        .map(|n| n.id.clone())
        .collect()
}

/// The nodes to ask now: checkable ones not being asked already, and with `all` false only
/// those never asked (`asked`), which is what opening a workflow wants.
pub fn due(
    wf: &Workflow,
    catalog: &Catalog,
    signed_in: bool,
    asked: impl Fn(&str) -> bool,
    busy: &HashSet<String>,
    all: bool,
) -> Vec<String> {
    checkable_ids(wf, catalog, signed_in)
        .into_iter()
        .filter(|id| !busy.contains(id) && (all || !asked(id)))
        .collect()
}

/// The nodes of a Watch round, `None` while any of them is still being asked, so rounds
/// never overlap.
pub fn round(ids: &[String], busy: &HashSet<String>) -> Option<Vec<String>> {
    if ids.iter().any(|id| busy.contains(id)) {
        return None;
    }
    Some(ids.to_vec())
}

/// Answers whose settings changed, whose node is gone, or that were asked with an account
/// other than the one signed in now (`account`, an id).
pub fn stale_ids(
    wf: &Workflow,
    entries: &HashMap<String, Entry>,
    account: Option<&str>,
) -> Vec<String> {
    entries
        .iter()
        .filter(|(id, e)| wf.node(id).is_none_or(|n| key_of(n, account) != e.key))
        .map(|(id, _)| id.clone())
        .collect()
}

/// (tone, word) for an answer. The tone is the one the service states use, so the same marks
/// show; the word is a repository's.
pub fn words(seen: &Seen) -> (&'static str, String) {
    let Seen::Status(status) = seen else {
        return ("idle", "CI unknown".into());
    };
    let word = match status.checks {
        RepoChecks::None => "No CI runs",
        RepoChecks::Queued { .. } => "CI queued",
        RepoChecks::Running { .. } => "CI running",
        RepoChecks::Passed { .. } => "CI passed",
        RepoChecks::Failed { .. } => "CI failed",
        RepoChecks::Unknown { .. } => "CI unknown",
    };
    (health_mark(repo_health(status).state).0, word.into())
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// "main at 1a2b3c4: Fix the login page".
fn commit_text(status: &RepoStatus) -> String {
    let head = format!("{} at {}", status.branch, short(&status.sha));
    match status.message.trim() {
        "" => head,
        message => format!("{head}: {message}"),
    }
}

/// The commit line of the inspector: the card's text and the date as GitHub sent it.
pub fn commit_line(status: &RepoStatus) -> String {
    match &status.date {
        Some(date) => format!("{} ({date})", commit_text(status)),
        None => commit_text(status),
    }
}

/// The newest Actions run, as a sentence.
pub fn ci_line(checks: &RepoChecks) -> String {
    match checks {
        RepoChecks::None => "No GitHub Actions runs on this branch yet.".into(),
        RepoChecks::Queued { name } => format!("Run {name} is queued."),
        RepoChecks::Running { name } => format!("Run {name} is running."),
        RepoChecks::Passed { name } => format!("Run {name} passed."),
        RepoChecks::Failed { name, conclusion } => format!("Run {name} failed ({conclusion})."),
        RepoChecks::Unknown { detail } => detail.clone(),
    }
}

/// The line under a card's title: the repository and branch until it was asked, then the
/// commit, or the sentence that says why the call failed.
pub fn card_line(node: &Node, seen: Option<&Seen>) -> String {
    match seen {
        Some(Seen::Status(status)) => commit_text(status),
        Some(Seen::Failed(message)) => message.clone(),
        None => {
            let (repo, branch, ..) = key_of(node, None);
            match (repo.as_str(), branch.as_str()) {
                ("", _) => "Repository not set".into(),
                (_, "") => repo,
                _ => format!("{repo} · {branch}"),
            }
        }
    }
}

/// The result of a call as what is kept: the answer, and the health the rest of the canvas
/// reads. A failed call is Unknown, never a guess.
pub fn outcome(result: Result<RepoStatus, String>) -> (Seen, Health) {
    match result {
        Ok(status) => {
            let health = repo_health(&status);
            (Seen::Status(status), health)
        }
        Err(message) => {
            let health = Health::unknown(message.clone());
            (Seen::Failed(message), health)
        }
    }
}

/// The inspector's Repository section. `age` is how long ago the answer came.
pub fn panel(can_ask: bool, seen: Option<&Seen>, age: Option<String>) -> Panel {
    let reason = if can_ask {
        ""
    } else {
        "Enter the repository, then sign in to GitHub above or store a personal access token to check it."
    };
    let age = age.unwrap_or_else(|| "just now".into());
    match seen {
        None => Panel {
            tone: "idle",
            state: "Not checked yet".into(),
            detail: if can_ask {
                "Refresh asks GitHub from this PC for the newest commit and its CI result. It changes nothing.".into()
            } else {
                String::new()
            },
            reason,
            ..Panel::default()
        },
        Some(seen @ Seen::Status(status)) => Panel {
            tone: words(seen).0,
            state: words(seen).1,
            commit: commit_line(status),
            ci: ci_line(&status.checks),
            detail: format!("Checked {age} from this PC. It asks GitHub only and changes nothing."),
            reason,
        },
        Some(seen @ Seen::Failed(message)) => Panel {
            tone: words(seen).0,
            state: words(seen).1,
            detail: format!("{message} Asked {age}."),
            reason,
            ..Panel::default()
        },
    }
}

#[cfg(test)]
mod tests;
