//! The GitHub repository node as a run step (ADR-032, WF-IMPL-15): Senvakara
//! asks GitHub from this PC whether the token (the node's personal access
//! token, or the signed-in account's) sees the repository and which commit
//! the branch is at. Nothing runs on a machine and nothing changes.

use super::{Outcome, RunCtx};
use crate::github::{call, short_sha, token, RepoNode, TokenSource};
use crate::state::CmdResult;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::CheckedNode;

fn stop_if_cancelled(ctx: &RunCtx) -> CmdResult<()> {
    if ctx.cancelled() {
        Err(CoreError::new(ErrorCode::Cancelled, "cancelled by user"))
    } else {
        Ok(())
    }
}

/// Proves the token sees the repository and names the branch's newest
/// commit. Each call may take up to 15 s; a cancel is honoured between them.
pub(super) async fn run_node(ctx: &RunCtx, node: &CheckedNode) -> CmdResult<Outcome> {
    if ctx.removing.is_some() {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            "A GitHub repository node changes nothing on a machine, so there is nothing to remove.",
        ));
    }
    let repo = RepoNode::from_params(&node.params)?;
    let title = ctx.title(&node.id);
    stop_if_cancelled(ctx)?;
    let token = token(&ctx.app, &repo).await?;
    ctx.mask(token.as_str());
    let seen_by = match token.source() {
        TokenSource::Account { login } => format!("the GitHub account {login}"),
        TokenSource::Personal => "the personal access token".to_string(),
    };
    stop_if_cancelled(ctx)?;

    let name = repo.name.clone();
    let info = call(&ctx.app, &token, move |client, token| {
        client.repo(token, &name)
    })
    .await?;
    let visibility = if info.private { "private" } else { "public" };
    ctx.log(format!(
        "[{title}] {} is visible to {seen_by} ({visibility})",
        info.full_name
    ));
    stop_if_cancelled(ctx)?;

    let (name, branch) = (repo.name.clone(), repo.branch.clone());
    let commit = call(&ctx.app, &token, move |client, token| {
        client.head(token, &name, &branch)
    })
    .await?;
    let short = short_sha(&commit.sha);
    ctx.log(format!(
        "[{title}] {} is at {short}: {}",
        repo.branch, commit.message
    ));
    Ok(Outcome {
        detail: format!("{} at {short}", repo.branch),
        changed: Some(false),
        exit_code: None,
    })
}
