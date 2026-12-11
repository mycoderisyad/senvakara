//! The Deploys tab of an app: GitHub Actions runs, Vercel and Cloudflare
//! deployments of its components in one list, newest first, each with its
//! provider, state, commit, message, author and link. A component whose
//! data cannot be read is listed apart with its reason.
//!
//! GitHub: the adapter reads the newest run of a branch only, without its
//! commit, so a repository gives one entry, its default branch's newest
//! run with the branch head's commit; a run list per commit would need a
//! new adapter call.

use senvakara_adapters_github::RepoName;
use senvakara_storage::ComponentRecord;
use serde::Serialize;

use super::data::{deployments, run_word, DeployItem};
use super::outcome::{from_github, Fetched, Unavailable};
use super::Ctx;

/// One entry of the Deploys tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeployEntry {
    pub component_id: String,
    pub component: String,
    #[serde(flatten)]
    pub item: DeployItem,
}

/// A component whose deployments could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeployGap {
    pub component_id: String,
    pub component: String,
    pub unavailable: Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct DeploysView {
    pub entries: Vec<DeployEntry>,
    pub gaps: Vec<DeployGap>,
}

/// Milliseconds of an RFC 3339 UTC time such as `2026-01-02T03:04:05Z`
/// (fractions and offsets other than `Z` are not read).
pub(crate) fn iso_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[10] != b'T' || !text.ends_with('Z') {
        return None;
    }
    let num = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hour, minute, second) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + hour) * 60 + minute) * 60_000 + second.min(60) * 1000)
}

/// The newest run of `repo`'s default branch with the branch head.
pub(crate) fn github_run(ctx: &Ctx<'_>, repo: &RepoName) -> Fetched<Vec<DeployItem>> {
    let token = (ctx.github)()?;
    let api = ctx.env.api;
    let failed = |error| from_github(error, &token);
    let branch = api.gh_default_branch(&token, repo).map_err(failed)?;
    let Some(run) = api.gh_latest_run(&token, repo, &branch).map_err(failed)? else {
        return Ok(Vec::new());
    };
    let head = api.gh_head(&token, repo, &branch).map_err(failed)?;
    let message = head.message.lines().next().unwrap_or_default().to_string();
    Ok(vec![DeployItem {
        id: if run.url.is_empty() {
            format!("{repo}@{}", head.sha)
        } else {
            run.url.clone()
        },
        provider: "github".into(),
        state: run_word(&run.state),
        environment: Some(run.name),
        branch: Some(branch),
        sha: Some(head.sha),
        message: (!message.is_empty()).then_some(message),
        author: None,
        url: (!run.url.is_empty()).then_some(run.url),
        at_ms: head.date.as_deref().and_then(iso_ms),
    }])
}

/// Is `component` one the Deploys tab lists.
fn deploys_from(component: &ComponentRecord) -> bool {
    matches!(
        component.kind.as_str(),
        "provider_deployment" | "repository"
    ) && !component.locator.starts_with("cloudflare-zone:")
}

/// The Deploys tab of the components in `components`.
pub(crate) fn deploys(ctx: &Ctx<'_>, components: &[ComponentRecord]) -> DeploysView {
    let mut view = DeploysView::default();
    for component in components.iter().filter(|c| deploys_from(c)) {
        match deployments(ctx, component) {
            Ok(items) => view
                .entries
                .extend(items.into_iter().map(|item| DeployEntry {
                    component_id: component.id.clone(),
                    component: component.name.clone(),
                    item,
                })),
            Err(unavailable) => view.gaps.push(DeployGap {
                component_id: component.id.clone(),
                component: component.name.clone(),
                unavailable,
            }),
        }
    }
    // Newest first; entries without a time last, in a stable order.
    view.entries.sort_by(|a, b| {
        b.item
            .at_ms
            .cmp(&a.item.at_ms)
            .then(a.item.id.cmp(&b.item.id))
    });
    view
}
