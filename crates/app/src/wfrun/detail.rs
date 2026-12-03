//! Root-only node details on demand (ADR-038, WF-PROD-33): the firewall
//! rules and the unit's journal need root, so they never join the health
//! batch or Watch. Only this explicit call reads them, with the node
//! actions' sudo resolution (the password typed for this host, else the
//! cached one), in one exec of a fixed script limited to 20 s. Journal and
//! firewall text is masked with the node's secrets and the sudo password.

use super::health::saved_graph;
use super::remote::{password_line, SUDO};
use super::secrets::{apply_masks, mask_parts};
use super::sudo_cache;
use crate::state::{to_core, CmdResult};
use crate::workflows::catalog;
use crate::App;
use senvakara_adapters_ssh::{ExecEnd, ExecEvent, ExecLimits, Secret};
use senvakara_core::{CoreError, ErrorCode};
use senvakara_workflow::{
    awaits_review, check_params, detail_offered, detail_summary, node_host, parse_details,
    root_detail_args, secret_refs, DetailKind, DetailTarget, NodeDetail, ROOT_DETAIL_SCRIPT,
    ROOT_DETAIL_SECS,
};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Output kept from the root probes.
const MAX_OUTPUT: usize = 128 * 1024;
/// The first line the root script prints once sudo let it run.
const ROOT_OK: &str = "SV_ROOT_OK";

/// Root-only details the user asked for, for one node.
pub struct NodeDetailRequest {
    pub workflow_id: String,
    pub node_id: String,
    /// `fw` and/or `journal`; the node must offer them.
    pub kinds: Vec<DetailKind>,
    /// The sudo password typed for this host; the cached one when `None`.
    pub sudo: Option<Secret>,
}

/// What the root probes found.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeDetailView {
    pub node_id: String,
    pub details: Vec<NodeDetail>,
    pub summary: Option<String>,
    /// When they were read, in milliseconds since the Unix epoch.
    pub checked_at: u64,
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

/// Reads the root-only details of one node now, connecting its host when
/// needed. Refused before anything is sent when a kind is not root-only or
/// not offered by the node, the node awaits a review, or no sudo password
/// is known for the host.
pub(crate) async fn workflow_node_detail_root(
    app: &Arc<App>,
    req: NodeDetailRequest,
) -> CmdResult<NodeDetailView> {
    let graph = saved_graph(app, &req.workflow_id)?;
    let node = graph
        .node(&req.node_id)
        .ok_or_else(|| invalid("this node is not in the workflow"))?;
    if awaits_review(node) {
        return Err(CoreError::new(
            ErrorCode::Unauthorized,
            "Review this node's scripts first: they came from an imported file.",
        ));
    }
    let module = catalog()
        .get(&node.module)
        .ok_or_else(|| invalid("this node's module is unknown"))?;
    let host_id = node_host(&graph, &node.id)
        .ok_or_else(|| invalid("this node does not run on an SSH host"))?;
    let pkg = crate::facts::cached(app, &host_id).and_then(|f| f.pkg);
    let params = check_params(&module.manifest.params, &node.params).unwrap_or_default();
    let target = DetailTarget::of(module, &params, pkg);
    let args = root_detail_args(&detail_offered(module), &req.kinds, &target).map_err(invalid)?;

    let typed: HashMap<String, Secret> = req
        .sudo
        .filter(|s| !s.is_empty())
        .map(|s| HashMap::from([(host_id.clone(), s)]))
        .unwrap_or_default();
    let password = sudo_cache::resolve(app, &host_id, &typed, &None).ok_or_else(|| {
        CoreError::new(
            ErrorCode::Unauthorized,
            sudo_cache::missing_password(app, &host_id),
        )
    })?;
    let mut masks = mask_parts(password.as_str());
    masks.extend(secret_masks(app, &params).await);

    let conn = app.state.connection(&host_id).await?;
    let mut argv: Vec<&str> = SUDO.to_vec();
    argv.extend(["bash", "-c", ROOT_DETAIL_SCRIPT, "sv-detail"]);
    argv.extend(args.iter().map(String::as_str));
    let stdin = password_line(&Some(password.clone()));
    let mut stdout: Vec<u8> = Vec::new();
    let report = conn
        .exec_stream(
            &argv,
            stdin.as_ref().map(|s| s.as_bytes()),
            ExecLimits {
                timeout: Duration::from_secs(ROOT_DETAIL_SECS),
                drain: Duration::from_secs(2),
            },
            watch::channel(false).1,
            |event| {
                if let ExecEvent::Stdout(bytes) = event {
                    if stdout.len() < MAX_OUTPUT {
                        stdout.extend_from_slice(&bytes);
                    }
                }
            },
            || async {},
        )
        .await
        .map_err(|e| to_core("read the node's details", e))?;
    let text = String::from_utf8_lossy(&stdout);
    let mut lines = text.lines();
    if !lines.any(|l| l == ROOT_OK) {
        return Err(refused(app, &host_id, report.end));
    }
    app.state.sudo_cache.store(&host_id, &password);
    let rest: Vec<&str> = lines.collect();
    let mut details = parse_details(&rest);
    for row in details.iter_mut().flat_map(|d| d.rows.iter_mut()) {
        for value in row.values_mut() {
            *value = apply_masks(value, &masks);
        }
    }
    Ok(NodeDetailView {
        node_id: req.node_id,
        summary: detail_summary(&details),
        details,
        checked_at: super::states::now_ms(),
    })
}

/// Why the root script never started: sudo refused the password (which
/// leaves the cache), or the exec did not finish.
fn refused(app: &App, host_id: &str, end: ExecEnd) -> CoreError {
    match end {
        ExecEnd::Exited(_) => {
            app.state.sudo_cache.forget(Some(host_id));
            let name = app
                .state
                .db
                .lock()
                .unwrap()
                .get_host(host_id)
                .map_or(host_id.to_string(), |h| h.display_name);
            CoreError::new(
                ErrorCode::Unauthorized,
                format!("{name} did not accept the sudo password"),
            )
        }
        ExecEnd::TimedOut => CoreError::new(
            ErrorCode::Timeout,
            format!("the host did not answer within {ROOT_DETAIL_SECS} s"),
        ),
        _ => CoreError::new(
            ErrorCode::HostOffline,
            "the connection ended before the details were read",
        ),
    }
}

/// The masks of the node's secret settings, read from Credential Manager.
/// A secret that cannot be read is left out: the journal of a node whose
/// secret is gone cannot show it either.
async fn secret_masks(
    app: &Arc<App>,
    params: &std::collections::BTreeMap<String, senvakara_workflow::ParamValue>,
) -> Vec<String> {
    let refs = secret_refs(params);
    if refs.is_empty() {
        return Vec::new();
    }
    let app = app.clone();
    app.rt
        .clone()
        .spawn_blocking(move || {
            let Some(store) = app.state.secrets.as_ref() else {
                return Vec::new();
            };
            refs.into_iter()
                .filter_map(|(_, reference)| store.get(&reference).ok().flatten())
                .flat_map(|value| mask_parts(&value))
                .collect()
        })
        .await
        .unwrap_or_default()
}
