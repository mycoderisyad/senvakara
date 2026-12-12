//! Log lines of a provider component, with how long the provider keeps
//! them as data for the UI, and the window cut to what the provider
//! answers for: Vercel streams runtime logs of one deployment, Workers Logs
//! keep 7 days, Supabase answers for 24 hours at a time.

use senvakara_adapters_providers::supabase::LogSource;
use senvakara_adapters_providers::{Level, LogLine, Window};
use senvakara_storage::ComponentRecord;
use serde::Serialize;

use super::cache::LOGS_SECS;
use super::data::{deployments, key, target_of};
use super::outcome::{Fetched, Reason, Unavailable};
use super::{call, provider_auth, Ctx, Target};

pub(super) const DAY_MS: i64 = 86_400_000;
/// Log lines asked at a time.
const MAX_LOG_LINES: usize = 500;

/// Which logs and when.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LogQuery {
    pub from_ms: i64,
    pub to_ms: i64,
    /// Supabase only: `edge` (default), `postgres`, `postgrest`, `auth`,
    /// `storage`, `realtime`, `edge_functions`, `function_logs`, `pooler`.
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogEntry {
    pub time_ms: Option<i64>,
    /// `debug`, `info`, `warning`, `error`, `fatal` or the provider's word.
    pub level: String,
    pub message: String,
    pub source: Option<String>,
    pub path: Option<String>,
    pub status: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogsView {
    pub lines: Vec<LogEntry>,
    /// The provider had more lines than were asked for.
    pub more: bool,
    /// How long the provider keeps these logs, as data for the UI.
    pub retention: String,
    /// The window actually asked, after the provider's limits.
    pub from_ms: i64,
    pub to_ms: i64,
    /// Set when the window was cut or does not apply.
    pub note: Option<String>,
}

fn level_word(level: &Level) -> String {
    match level {
        Level::Debug => "debug".into(),
        Level::Info => "info".into(),
        Level::Warning => "warning".into(),
        Level::Error => "error".into(),
        Level::Fatal => "fatal".into(),
        Level::Other(word) => word.to_lowercase(),
    }
}

fn entry(line: LogLine) -> LogEntry {
    LogEntry {
        time_ms: line.time_ms,
        level: level_word(&line.level),
        message: line.message,
        source: line.source,
        path: line.path,
        status: line.status,
    }
}

/// `query`'s window cut to at most `max_ms`, ending where it ends.
pub(super) fn window(
    query: &LogQuery,
    now_ms: i64,
    max_ms: i64,
) -> Fetched<(Window, Option<String>)> {
    let to = if query.to_ms > 0 { query.to_ms } else { now_ms };
    let mut from = query.from_ms.max(0);
    let mut note = None;
    if to - from > max_ms {
        from = to - max_ms;
        note = Some(format!(
            "Cut to the last {} hours: the provider answers for no longer.",
            max_ms / 3_600_000
        ));
    }
    Window::new(from, to)
        .map(|window| (window, note))
        .map_err(|e| Unavailable::new(Reason::Failed, e.to_string()))
}

fn log_source(name: Option<&str>) -> Fetched<LogSource> {
    Ok(match name.unwrap_or("edge") {
        "edge" => LogSource::Edge,
        "postgres" => LogSource::Postgres,
        "postgrest" => LogSource::Postgrest,
        "auth" => LogSource::Auth,
        "storage" => LogSource::Storage,
        "realtime" => LogSource::Realtime,
        "edge_functions" => LogSource::EdgeFunctions,
        "function_logs" => LogSource::FunctionLogs,
        "pooler" => LogSource::Pooler,
        other => {
            return Err(Unavailable::new(
                Reason::NotFound,
                format!("{other} is not a Supabase log source."),
            ))
        }
    })
}

/// The cache key part of a window: whole half minutes, so a screen that
/// asks every few seconds shares one call.
pub(super) fn window_key(query: &LogQuery) -> String {
    format!(
        "{}-{}-{}",
        query.from_ms / 30_000,
        query.to_ms / 30_000,
        query.source.as_deref().unwrap_or("")
    )
}

/// Log lines of a component in a window. Vercel streams the runtime logs
/// of the newest ready deployment and has no window.
pub(crate) fn logs(
    ctx: &Ctx<'_>,
    component: &ComponentRecord,
    query: &LogQuery,
) -> Fetched<LogsView> {
    let target = target_of(component)?;
    let cache_key = key("logs", component, &window_key(query));
    ctx.cache.get_or(&cache_key, LOGS_SECS, ctx.now, || match &target {
        Target::Vercel { project } => {
            let newest = deployments(ctx, component)?;
            let Some(chosen) = newest
                .iter()
                .find(|d| d.state == "ready")
                .or(newest.first())
            else {
                return Err(Unavailable::new(
                    Reason::NotFound,
                    "This project has no deployment to read logs of.",
                ));
            };
            let auth = provider_auth(ctx, component, super::ProviderKind::Vercel)?;
            let listed = call(ctx, &auth, |token| {
                ctx.env
                    .api
                    .vercel_runtime_logs(token, auth.scope.as_deref(), project, &chosen.id)
            })?;
            Ok(LogsView {
                lines: listed.items.into_iter().map(entry).collect(),
                more: listed.more,
                retention: "Vercel keeps runtime logs 1 hour on Hobby and 1 day on Pro.".into(),
                from_ms: query.from_ms,
                to_ms: query.to_ms,
                note: Some(format!(
                    "Runtime logs of deployment {} as Vercel streams them; the time window does not apply.",
                    chosen.id
                )),
            })
        }
        Target::Worker { account, script } => {
            let (window, note) = window(query, ctx.now_ms, 7 * DAY_MS)?;
            let auth = provider_auth(ctx, component, super::ProviderKind::Cloudflare)?;
            let listed = call(ctx, &auth, |token| {
                ctx.env
                    .api
                    .cf_worker_logs(token, account, script, window, MAX_LOG_LINES)
            })?;
            Ok(LogsView {
                lines: listed.items.into_iter().map(entry).collect(),
                more: listed.more,
                retention: "Cloudflare keeps Workers Logs 7 days.".into(),
                from_ms: window.from_ms(),
                to_ms: window.to_ms(),
                note,
            })
        }
        Target::Zone { zone } => {
            let (window, note) = window(query, ctx.now_ms, 30 * DAY_MS)?;
            let auth = provider_auth(ctx, component, super::ProviderKind::Cloudflare)?;
            let events = call(ctx, &auth, |token| {
                ctx.env.api.cf_firewall_events(token, zone, window)
            })?;
            let more = events.len() >= 100;
            let lines = events
                .into_iter()
                .map(|event| LogEntry {
                    time_ms: event.time_ms,
                    level: "warning".into(),
                    message: format!(
                        "{} by {} from {} ({})",
                        event.action, event.source, event.client_ip, event.country
                    ),
                    source: Some("firewall".into()),
                    path: Some(event.path),
                    status: None,
                })
                .collect();
            Ok(LogsView {
                lines,
                more,
                retention: "Firewall events: the newest 100 in the window, as long as the zone's plan keeps them.".into(),
                from_ms: window.from_ms(),
                to_ms: window.to_ms(),
                note,
            })
        }
        Target::Supabase { project } => {
            let source = log_source(query.source.as_deref())?;
            let (window, note) = window(query, ctx.now_ms, DAY_MS)?;
            let auth = provider_auth(ctx, component, super::ProviderKind::Supabase)?;
            let listed = call(ctx, &auth, |token| {
                ctx.env
                    .api
                    .sb_logs(token, project, source, window, MAX_LOG_LINES)
            })?;
            Ok(LogsView {
                lines: listed.items.into_iter().map(entry).collect(),
                more: listed.more,
                retention: "Supabase keeps logs 1 day on Free and 7 days on Pro; one query covers at most 24 hours.".into(),
                from_ms: window.from_ms(),
                to_ms: window.to_ms(),
                note,
            })
        }
        Target::Pages { .. } | Target::Github { .. } => Err(Unavailable::not_offered("A log")),
    })
}

/// The build log of one Vercel deployment.
pub(crate) fn build_log(
    ctx: &Ctx<'_>,
    component: &ComponentRecord,
    deployment: &str,
) -> Fetched<Vec<LogEntry>> {
    let Target::Vercel { .. } = target_of(component)? else {
        return Err(Unavailable::not_offered("A build log"));
    };
    ctx.cache.get_or(
        &key("build", component, deployment),
        LOGS_SECS,
        ctx.now,
        || {
            let auth = provider_auth(ctx, component, super::ProviderKind::Vercel)?;
            let lines = call(ctx, &auth, |token| {
                ctx.env.api.vercel_build_log(
                    token,
                    auth.scope.as_deref(),
                    deployment,
                    MAX_LOG_LINES,
                )
            })?;
            Ok(lines.into_iter().map(entry).collect())
        },
    )
}
