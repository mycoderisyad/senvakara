//! The data of one provider component: deployments, health, request
//! counts, domains and security alerts (logs are in [`super::logs`]),
//! each kept in the cache for its stated time and each [`Unavailable`]
//! with a reason when it cannot be shown. A provider that has no such
//! data says so ("not offered").

use senvakara_adapters_github::{Alerts, RunState};
use senvakara_adapters_providers::supabase::{Health, Interval, Service};
use senvakara_adapters_providers::{DeployState, Deployment};
use senvakara_storage::ComponentRecord;
use serde::Serialize;

use super::cache::{ANALYTICS_SECS, DEPLOYS_SECS, HEALTH_SECS, SECURITY_SECS};
use super::logs::{window, window_key, LogQuery, DAY_MS};
use super::outcome::{from_github, Fetched, Reason, Unavailable};
use super::{call, provider_auth, Ctx, Target};

/// Deployments asked of Vercel at a time.
const MAX_DEPLOYS: usize = 20;

/// One deployment, or the newest workflow run of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeployItem {
    pub id: String,
    /// `vercel`, `cloudflare` or `github`.
    pub provider: String,
    /// The state in lower case: `ready`, `building`, `failed`, `success`,
    /// `failure`, `in_progress` and the like.
    pub state: String,
    pub environment: Option<String>,
    pub branch: Option<String>,
    pub sha: Option<String>,
    pub message: Option<String>,
    /// Who made it, where the provider says; none of them do today.
    pub author: Option<String>,
    pub url: Option<String>,
    pub at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceHealthView {
    pub service: String,
    /// `healthy`, `unhealthy`, `coming_up` or the provider's word.
    pub health: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HealthView {
    /// `unhealthy` when any service is, `coming_up` when any is,
    /// `healthy` when all are, else `unknown`.
    pub overall: String,
    pub services: Vec<ServiceHealthView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrafficPointView {
    pub time_ms: Option<i64>,
    pub requests: u64,
    /// Errors where the provider counts them (Workers).
    pub errors: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrafficView {
    pub points: Vec<TrafficPointView>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DomainView {
    pub name: String,
    pub verified: bool,
    pub redirect: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecurityAlert {
    pub number: u64,
    pub severity: Option<String>,
    /// The advisory, rule or secret type; never a secret.
    pub title: String,
    pub url: String,
    pub created_at: Option<String>,
}

/// One kind of GitHub alert, as GitHub answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub enum AlertList {
    Listed {
        items: Vec<SecurityAlert>,
        more: bool,
    },
    NotEnabled,
    NoPermission,
    NeedsAddOn,
    Unavailable {
        #[serde(flatten)]
        gap: Unavailable,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecurityAlertsView {
    pub dependabot: AlertList,
    pub code_scanning: AlertList,
    pub secret_scanning: AlertList,
}

/// The target of a provider component.
pub(crate) fn target_of(component: &ComponentRecord) -> Fetched<Target> {
    Target::parse(&component.locator).ok_or_else(|| {
        Unavailable::new(
            Reason::NotFound,
            "This component does not point at a provider project.",
        )
    })
}

pub(super) fn key(what: &str, component: &ComponentRecord, extra: &str) -> String {
    format!("{what}|{}|{}|{extra}", component.id, component.locator)
}

pub(crate) fn state_word(state: &DeployState) -> String {
    match state {
        DeployState::Queued => "queued".into(),
        DeployState::Building => "building".into(),
        DeployState::Ready => "ready".into(),
        DeployState::Failed => "failed".into(),
        DeployState::Canceled => "canceled".into(),
        DeployState::Skipped => "skipped".into(),
        DeployState::Other(word) => word.to_lowercase(),
    }
}

pub(crate) fn run_word(state: &RunState) -> String {
    match state {
        RunState::Queued => "queued".into(),
        RunState::Running => "in_progress".into(),
        RunState::Passed => "success".into(),
        RunState::Failed(word) | RunState::Other(word) => word.to_lowercase(),
    }
}

fn deploy_item(provider: &str, deployment: Deployment) -> DeployItem {
    DeployItem {
        id: deployment.id,
        provider: provider.into(),
        state: state_word(&deployment.state),
        environment: deployment.environment,
        branch: deployment.branch,
        sha: deployment.commit,
        message: deployment.message,
        author: None,
        url: deployment.url,
        at_ms: deployment.created_ms,
    }
}

/// Deployments of a Vercel or Cloudflare component, or the newest run of
/// a repository's default branch, newest first.
pub(crate) fn deployments(ctx: &Ctx<'_>, component: &ComponentRecord) -> Fetched<Vec<DeployItem>> {
    let target = target_of(component)?;
    ctx.cache.get_or(
        &key("deploys", component, ""),
        DEPLOYS_SECS,
        ctx.now,
        || {
            let provider = target.provider_name();
            let listed = match &target {
                Target::Github { repo } => return super::deploys::github_run(ctx, repo),
                Target::Zone { .. } | Target::Supabase { .. } => {
                    return Err(Unavailable::not_offered("A deployment list"))
                }
                Target::Vercel { project } => {
                    let auth = provider_auth(ctx, component, super::ProviderKind::Vercel)?;
                    call(ctx, &auth, |token| {
                        ctx.env.api.vercel_deployments(
                            token,
                            auth.scope.as_deref(),
                            project,
                            MAX_DEPLOYS,
                        )
                    })?
                }
                Target::Worker { account, script } => {
                    let auth = provider_auth(ctx, component, super::ProviderKind::Cloudflare)?;
                    call(ctx, &auth, |token| {
                        ctx.env.api.cf_worker_deployments(token, account, script)
                    })?
                }
                Target::Pages { account, project } => {
                    let auth = provider_auth(ctx, component, super::ProviderKind::Cloudflare)?;
                    call(ctx, &auth, |token| {
                        ctx.env.api.cf_pages_deployments(token, account, project)
                    })?
                }
            };
            let mut items: Vec<DeployItem> = listed
                .items
                .into_iter()
                .map(|deployment| deploy_item(provider, deployment))
                .collect();
            items.sort_by_key(|item| std::cmp::Reverse(item.at_ms));
            Ok(items)
        },
    )
}

fn health_word(health: &Health) -> String {
    match health {
        Health::Healthy => "healthy".into(),
        Health::Unhealthy => "unhealthy".into(),
        Health::ComingUp => "coming_up".into(),
        Health::Other(word) => word.to_lowercase(),
    }
}

/// Health per service of a Supabase project.
pub(crate) fn health(ctx: &Ctx<'_>, component: &ComponentRecord) -> Fetched<HealthView> {
    let Target::Supabase { project } = target_of(component)? else {
        return Err(Unavailable::not_offered("Health per service"));
    };
    ctx.cache
        .get_or(&key("health", component, ""), HEALTH_SECS, ctx.now, || {
            let auth = provider_auth(ctx, component, super::ProviderKind::Supabase)?;
            let services = call(ctx, &auth, |token| {
                ctx.env.api.sb_health(token, &project, &Service::ALL)
            })?;
            let services: Vec<ServiceHealthView> = services
                .into_iter()
                .map(|s| ServiceHealthView {
                    service: s.service,
                    health: health_word(&s.health),
                    error: s.error,
                })
                .collect();
            let any = |word: &str| services.iter().any(|s| s.health == word);
            let overall = if any("unhealthy") {
                "unhealthy"
            } else if any("coming_up") {
                "coming_up"
            } else if !services.is_empty() && services.iter().all(|s| s.health == "healthy") {
                "healthy"
            } else {
                "unknown"
            };
            Ok(HealthView {
                overall: overall.into(),
                services,
            })
        })
}

/// The Supabase bucket that covers `span_ms`.
fn interval(span_ms: i64) -> Interval {
    const MIN: i64 = 60_000;
    match span_ms {
        s if s <= 15 * MIN => Interval::Minutes15,
        s if s <= 30 * MIN => Interval::Minutes30,
        s if s <= 60 * MIN => Interval::Hour1,
        s if s <= 180 * MIN => Interval::Hours3,
        s if s <= DAY_MS => Interval::Day1,
        s if s <= 3 * DAY_MS => Interval::Days3,
        _ => Interval::Days7,
    }
}

/// Request counts of a Worker, a zone or a Supabase project.
pub(crate) fn analytics(
    ctx: &Ctx<'_>,
    component: &ComponentRecord,
    query: &LogQuery,
) -> Fetched<TrafficView> {
    let target = target_of(component)?;
    let cache_key = key("traffic", component, &window_key(query));
    ctx.cache
        .get_or(&cache_key, ANALYTICS_SECS, ctx.now, || match &target {
            Target::Worker { account, script } => {
                let (window, note) = window(query, ctx.now_ms, 30 * DAY_MS)?;
                let auth = provider_auth(ctx, component, super::ProviderKind::Cloudflare)?;
                let rows = call(ctx, &auth, |token| {
                    ctx.env
                        .api
                        .cf_worker_analytics(token, account, script, window)
                })?;
                let mut points: Vec<TrafficPointView> = Vec::new();
                for row in rows {
                    match points.iter_mut().find(|p| p.time_ms == row.time_ms) {
                        Some(point) => {
                            point.requests += row.requests;
                            point.errors = Some(point.errors.unwrap_or(0) + row.errors);
                        }
                        None => points.push(TrafficPointView {
                            time_ms: row.time_ms,
                            requests: row.requests,
                            errors: Some(row.errors),
                        }),
                    }
                }
                Ok(TrafficView { points, note })
            }
            Target::Zone { zone } => {
                let (window, note) = window(query, ctx.now_ms, 30 * DAY_MS)?;
                let auth = provider_auth(ctx, component, super::ProviderKind::Cloudflare)?;
                let rows = call(ctx, &auth, |token| {
                    ctx.env.api.cf_zone_traffic(token, zone, window)
                })?;
                let points = rows
                    .into_iter()
                    .map(|row| TrafficPointView {
                        time_ms: row.hour_ms,
                        requests: row.requests.unwrap_or(0),
                        errors: None,
                    })
                    .collect();
                Ok(TrafficView { points, note })
            }
            Target::Supabase { project } => {
                let span = query.to_ms.max(ctx.now_ms) - query.from_ms.max(0);
                let auth = provider_auth(ctx, component, super::ProviderKind::Supabase)?;
                let rows = call(ctx, &auth, |token| {
                    ctx.env
                        .api
                        .sb_request_counts(token, project, interval(span))
                })?;
                let points = rows
                    .into_iter()
                    .map(|row| TrafficPointView {
                        time_ms: row.time_ms,
                        requests: row.auth + row.realtime + row.rest + row.storage,
                        errors: None,
                    })
                    .collect();
                Ok(TrafficView {
                    points,
                    note: Some(
                        "Supabase counts requests in fixed buckets up to now; the nearest one is shown."
                            .into(),
                    ),
                })
            }
            _ => Err(Unavailable::not_offered("Request counts")),
        })
}

/// The domains of a Vercel project.
pub(crate) fn domains(ctx: &Ctx<'_>, component: &ComponentRecord) -> Fetched<Vec<DomainView>> {
    let Target::Vercel { project } = target_of(component)? else {
        return Err(Unavailable::not_offered("A domain list"));
    };
    ctx.cache.get_or(
        &key("domains", component, ""),
        DEPLOYS_SECS,
        ctx.now,
        || {
            let auth = provider_auth(ctx, component, super::ProviderKind::Vercel)?;
            let listed = call(ctx, &auth, |token| {
                ctx.env
                    .api
                    .vercel_domains(token, auth.scope.as_deref(), &project)
            })?;
            Ok(listed
                .items
                .into_iter()
                .map(|d| DomainView {
                    name: d.name,
                    verified: d.verified,
                    redirect: d.redirect,
                })
                .collect())
        },
    )
}

fn alert_list<T>(
    answer: Result<Alerts<T>, senvakara_adapters_github::Error>,
    token: &str,
    view: impl Fn(T) -> SecurityAlert,
) -> AlertList {
    match answer {
        Ok(Alerts::Listed { items, more }) => AlertList::Listed {
            items: items.into_iter().map(view).collect(),
            more,
        },
        Ok(Alerts::NotEnabled) => AlertList::NotEnabled,
        Ok(Alerts::NoPermission) => AlertList::NoPermission,
        Ok(Alerts::NeedsAddOn) => AlertList::NeedsAddOn,
        Err(error) => AlertList::Unavailable {
            gap: from_github(error, token),
        },
    }
}

/// The open Dependabot, code scanning and secret scanning alerts of a
/// repository, each as GitHub answered.
pub(crate) fn security(ctx: &Ctx<'_>, component: &ComponentRecord) -> Fetched<SecurityAlertsView> {
    let Target::Github { repo } = target_of(component)? else {
        return Err(Unavailable::not_offered("Security alerts"));
    };
    ctx.cache.get_or(
        &key("security", component, ""),
        SECURITY_SECS,
        ctx.now,
        || {
            let token = (ctx.github)()?;
            let api = ctx.env.api;
            Ok(SecurityAlertsView {
                dependabot: alert_list(api.gh_dependabot(&token, &repo), &token, |a| {
                    SecurityAlert {
                        number: a.number,
                        severity: Some(a.severity),
                        title: format!("{} ({})", a.summary, a.package),
                        url: a.url,
                        created_at: a.created_at,
                    }
                }),
                code_scanning: alert_list(api.gh_code_scanning(&token, &repo), &token, |a| {
                    SecurityAlert {
                        number: a.number,
                        severity: a.security_severity.or(a.severity),
                        title: a.description,
                        url: a.url,
                        created_at: a.created_at,
                    }
                }),
                secret_scanning: alert_list(api.gh_secret_scanning(&token, &repo), &token, |a| {
                    SecurityAlert {
                        number: a.number,
                        severity: None,
                        title: a.secret_type_name.unwrap_or(a.secret_type),
                        url: a.url,
                        created_at: a.created_at,
                    }
                }),
            })
        },
    )
}
