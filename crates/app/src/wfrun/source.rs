//! A host action that takes its source from a GitHub repository node
//! (ADR-032): its scripts get the repository's public settings as
//! `SV_SOURCE_*`, and before its check `key.sh` makes a deploy key on the host
//! that Senvakara registers, read-only, on the repository from this PC. The
//! token is the repository node's personal access token or, without one, the
//! signed-in GitHub account's: it is read here, sent only to GitHub, and never
//! reaches the host, a script or this node's secret block.

use super::remote::{run_script, HostRun};
use super::runner::{cancelled_by_user, FailAs, Failure, StepCtx};
use super::secrets::NodeSecrets;
use crate::github::{call_with, token, GithubToken, RepoNode, TokenKind};
use crate::state::CmdResult;
use crate::workflows::catalog;
use senvakara_adapters_github::Error as GhError;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::{
    check_params, parse_deploy_key, source_exports, Catalog, CheckedNode, FailureKind, ParamValue,
    ResolvedScript, Workflow,
};
use std::collections::BTreeMap;
use std::time::Duration;

/// Longest deploy key title GitHub takes, in characters.
const TITLE_MAX: usize = 100;

/// The checked settings of the node `node` takes its source from, or `None`
/// when it takes none. Fails with a sentence when that node is gone or not
/// set up.
fn source_values(
    graph: &Workflow,
    catalog: &Catalog,
    node: &CheckedNode,
) -> Result<Option<BTreeMap<String, ParamValue>>, String> {
    let Some(id) = &node.source else {
        return Ok(None);
    };
    let gone = || {
        "The GitHub repository node this node builds from is not in the workflow any more: connect one to it with \"uses the service of\".".to_string()
    };
    let source = graph.node(id).ok_or_else(gone)?;
    let module = catalog.get(&source.module).ok_or_else(gone)?;
    check_params(&module.manifest.params, &source.params)
        .map(Some)
        .map_err(|problem| {
            format!("The GitHub repository node this node builds from is not set up yet ({problem}): fix it first.")
        })
}

/// The `export SV_SOURCE_*` lines every script of `node` starts with; empty
/// when it takes no source. The token is left out.
pub(super) fn source_head(graph: &Workflow, node: &CheckedNode) -> CmdResult<String> {
    let invalid = |e: String| CoreError::new(ErrorCode::InvalidInput, e);
    match source_values(graph, catalog(), node).map_err(invalid)? {
        Some(values) => source_exports(&values).map_err(invalid),
        None => Ok(String::new()),
    }
}

/// The deploy key's title on GitHub, `Senvakara: <deployment> on <host>`, as
/// one line of at most 100 characters.
pub(super) fn deploy_key_title(deployment: &str, host: &str) -> String {
    let line: String = format!("Senvakara: {deployment} on {host}")
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cut: String = line.trim().chars().take(TITLE_MAX).collect();
    cut.trim_end().to_string()
}

/// Runs `key.sh` (like any script of the node), takes the public key it
/// printed, and registers it read-only on the source repository unless it is
/// already there. Once `key.sh` ran, a GitHub refusal or an unreachable
/// GitHub is a precondition of the deploy that failed, never a reason to run
/// the step again by itself.
#[allow(clippy::too_many_arguments)]
pub(super) async fn register_deploy_key(
    ctx: &StepCtx<'_>,
    host: &mut HostRun,
    node: &CheckedNode,
    n: usize,
    head: &str,
    script: &ResolvedScript,
    title: &str,
    timeout: Duration,
    secrets: &NodeSecrets,
) -> Result<(), Failure> {
    let mut stdout = Vec::new();
    let code = run_script(
        ctx,
        host,
        node,
        script,
        n,
        head,
        title,
        timeout,
        secrets,
        Some(&mut stdout),
    )
    .await?;
    if code != 0 {
        return Err(Failure::exit(
            code,
            format!("key.sh failed with exit status {code}"),
        ));
    }
    let precondition = |message: String| Failure::new(FailureKind::Precondition, message);
    let key = parse_deploy_key(&String::from_utf8_lossy(&stdout))
        .map_err(|e| Failure::new(FailureKind::Exit, e))?;
    let values = source_values(&ctx.graph, catalog(), node)
        .map_err(precondition)?
        .ok_or_else(|| precondition("this node takes no source".into()))?;
    let repo = RepoNode::from_params(&values).fail_as(FailureKind::Precondition)?;
    let deployment = match node.params.get("name") {
        Some(ParamValue::Text(name)) => name.as_str(),
        _ => node.id.as_str(),
    };
    let key_title = deploy_key_title(deployment, &host.name);
    let token = token(&ctx.app, &repo)
        .await
        .fail_as(FailureKind::Precondition)?;
    ctx.mask(token.as_str());
    if ctx.cancelled() {
        return Err(cancelled_by_user());
    }
    let name = repo.name.clone();
    let added = call_with(
        &ctx.app,
        &token,
        move |client, token| {
            client
                .ensure_deploy_key(token, &name, &key_title, &key)
                .map(|(_, added)| added)
        },
        deploy_key_err,
    )
    .await
    .map_err(|e| {
        let kind = match e.code {
            ErrorCode::Cancelled => FailureKind::Cancelled,
            _ => FailureKind::Precondition,
        };
        Failure::new(kind, e.message)
    })?;
    ctx.log(if added {
        format!("[{title}] Deploy key added to {} (read-only).", repo.name)
    } else {
        format!("[{title}] Deploy key is already on {}.", repo.name)
    });
    Ok(())
}

/// A refusal of the deploy-key calls, worded for the signed-in account: the
/// GitHub App needs the Administration permission and must be installed on
/// the repository. A personal access token keeps the usual wording.
fn deploy_key_err(error: GhError, token: &GithubToken) -> CoreError {
    match error {
        GhError::Forbidden(text) if token.kind() == TokenKind::Account => {
            let text = text.replace(token.as_str(), "[secret]");
            crate::logging::warn(&format!("github: deploy key refused: {text}"));
            CoreError::new(
                ErrorCode::Unauthorized,
                format!("GitHub refused to add the deploy key ({text}). The GitHub App needs the Administration permission (read and write) and must be installed on this repository: accept the App's permissions on GitHub or install it there, then run again."),
            )
        }
        other => token.error(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use senvakara_workflow::{plan, Binding, Edge, EdgeKind, Node, Permissions};
    use serde_json::json;

    fn node(id: &str, module: &str) -> Node {
        serde_json::from_value(json!({ "id": id, "module": module })).unwrap()
    }

    /// Host `h`, repository `r` and deploy `d` that runs on `h` and uses `r`.
    fn deploy_workflow() -> Workflow {
        let mut host = node("h", "host.ssh");
        host.binding = Some(Binding::Host {
            host_id: "host-1".into(),
        });
        let mut deploy = node("d", "deployment.github_deploy");
        deploy.params.insert("name".into(), json!("shop-api"));
        let mut repo = node("r", "integration.github_repo");
        repo.params
            .insert("repo".into(), json!("octo-org/shop-api"));
        repo.params.insert("token".into(), json!("secret-1"));
        let edge = |from: &str, to: &str, kind| Edge {
            from: from.into(),
            to: to.into(),
            kind,
            when: Default::default(),
        };
        Workflow {
            nodes: vec![host, deploy, repo],
            edges: vec![
                edge("d", "h", EdgeKind::Target),
                edge("r", "d", EdgeKind::DependsOn),
            ],
            permissions: Permissions {
                root: true,
                install: true,
                shell: true,
                network: false,
            },
            ..Workflow::default()
        }
    }

    fn deploy_step(wf: &Workflow) -> CheckedNode {
        let p = plan(wf, catalog()).unwrap();
        p.steps.into_iter().find(|s| s.id == "d").unwrap()
    }

    #[test]
    fn the_deploy_scripts_get_the_repository_but_not_the_token() {
        let wf = deploy_workflow();
        let head = source_head(&wf, &deploy_step(&wf)).unwrap();
        assert!(head.contains("export SV_SOURCE_REPO='octo-org/shop-api'\n"));
        assert!(head.contains("export SV_SOURCE_BRANCH='main'\n"));
        assert!(!head.contains("TOKEN"));
        assert!(!head.contains("secret-1"));
    }

    #[test]
    fn a_node_without_a_source_gets_no_source_lines() {
        let wf = deploy_workflow();
        let mut step = deploy_step(&wf);
        step.source = None;
        assert_eq!(source_head(&wf, &step).unwrap(), "");
    }

    #[test]
    fn a_missing_or_unfinished_source_node_is_named_in_a_sentence() {
        let mut wf = deploy_workflow();
        let step = deploy_step(&wf);
        wf.nodes[2].params.remove("repo");
        let error = source_head(&wf, &step).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            error.message.contains("is not set up yet"),
            "{}",
            error.message
        );

        wf.nodes.retain(|n| n.id != "r");
        let error = source_head(&wf, &step).unwrap_err();
        assert!(
            error.message.contains("not in the workflow any more"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_refused_deploy_key_names_the_app_permission_only_for_the_account() {
        use crate::github::{test_token, TokenSource};
        let refused = || GhError::Forbidden("Resource not accessible by integration".into());
        let account = test_token(
            TokenSource::Account {
                login: "mona".into(),
            },
            "ghu_secret",
        );
        let error = deploy_key_err(refused(), &account);
        assert_eq!(error.code, ErrorCode::Unauthorized);
        assert!(error.message.contains("Administration permission"));
        assert!(error.message.contains("installed on this repository"));

        let personal = test_token(TokenSource::Personal, "github_pat_secret");
        let error = deploy_key_err(refused(), &personal);
        assert!(error.message.contains("the token lacks a permission"));
        assert!(!error.message.contains("GitHub App"));
    }

    #[test]
    fn the_deploy_key_title_is_one_line_of_at_most_100_characters() {
        assert_eq!(
            deploy_key_title("shop-api", "Office VPS"),
            "Senvakara: shop-api on Office VPS"
        );
        assert_eq!(
            deploy_key_title("shop-api", "line\nbreak"),
            "Senvakara: shop-api on line break"
        );
        let long = deploy_key_title("shop-api", &"é".repeat(200));
        assert_eq!(long.chars().count(), TITLE_MAX);
        assert!(!long.contains('\n'));
    }
}
