//! Supabase (MON-IMPL-26): projects, health per service, logs, request
//! counts and the Prometheus metrics, read with a personal access token
//! the user pasted, through the Management API on `api.supabase.com` only.
//!
//! Limits (https://supabase.com/docs/reference/api/introduction): 120
//! requests a minute per user, per project or organisation, per endpoint;
//! 30 a minute for the usage endpoints; the metrics endpoint 10 a minute
//! per user and project and is beta
//! (https://supabase.com/docs/guides/telemetry/metrics). This module keeps
//! to [`REQUESTS_PER_MINUTE`] in all, [`ANALYTICS_PER_MINUTE`] for logs and
//! usage, and [`METRICS_PER_MINUTE`]. Logs are kept 1 day on Free and 7 on
//! Pro; one logs query covers at most 24 hours.
//!
//! The logs endpoint MONITORING §9.1 named, `logs.all`, has been removed
//! (it answers 410); this module uses its replacement, `logs`, which takes
//! ClickHouse SQL over one `logs` table. The SQL is built here from a
//! [`LogSource`], never taken from the user.

mod metrics;
mod wire;

use crate::api::{now_epoch, Api, Budget, RateLimit};
use crate::https::{Host, Https, Request, Response, Token};
use crate::model::{Listed, LogLine, TokenCheck, Window};
use crate::time::format_secs;
use crate::wire::{check_id, encode};
use crate::Error;
use std::time::Duration;

/// This module's budget for all its calls.
pub const REQUESTS_PER_MINUTE: usize = 60;
/// This module's budget for logs and usage calls (Supabase: 30).
pub const ANALYTICS_PER_MINUTE: usize = 15;
/// This module's budget for the metrics endpoint (Supabase: 10).
pub const METRICS_PER_MINUTE: usize = 5;
const HOUR_MS: i64 = 3_600_000;

/// A Supabase project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// The project ref, its id in every other call.
    pub reference: String,
    pub name: String,
    pub region: Option<String>,
    pub status: ProjectStatus,
    /// The organisation's slug.
    pub organization: Option<String>,
    pub created_ms: Option<i64>,
}

/// A project's state, from the `status` words of the Management API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectStatus {
    Healthy,
    Unhealthy,
    /// Paused (`INACTIVE`).
    Paused,
    /// Starting, restoring, upgrading, pausing, resizing and the like.
    Busy,
    /// Setting up, restoring or pausing failed.
    Failed,
    /// Another word; holds it.
    Other(String),
}

/// A service whose health can be asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Auth,
    Db,
    Pooler,
    Realtime,
    Rest,
    Storage,
}

impl Service {
    pub const ALL: [Service; 6] = [
        Service::Auth,
        Service::Db,
        Service::Pooler,
        Service::Realtime,
        Service::Rest,
        Service::Storage,
    ];

    fn word(self) -> &'static str {
        match self {
            Service::Auth => "auth",
            Service::Db => "db",
            Service::Pooler => "pooler",
            Service::Realtime => "realtime",
            Service::Rest => "rest",
            Service::Storage => "storage",
        }
    }
}

/// How one service is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Healthy,
    Unhealthy,
    ComingUp,
    Other(String),
}

/// The health of one service of a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceHealth {
    /// The service's name as Supabase sends it, such as `auth`.
    pub service: String,
    pub health: Health,
    pub error: Option<String>,
}

/// A log source of a project (the `source` column of the `logs` table,
/// https://supabase.com/docs/guides/observability/log-field-reference).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSource {
    /// The API gateway: every request, with path and status.
    Edge,
    Postgres,
    Postgrest,
    Auth,
    Storage,
    Realtime,
    EdgeFunctions,
    FunctionLogs,
    Pooler,
}

impl LogSource {
    fn table(self) -> &'static str {
        match self {
            LogSource::Edge => "edge_logs",
            LogSource::Postgres => "postgres_logs",
            LogSource::Postgrest => "postgrest_logs",
            LogSource::Auth => "auth_logs",
            LogSource::Storage => "storage_logs",
            LogSource::Realtime => "realtime_logs",
            LogSource::EdgeFunctions => "function_edge_logs",
            LogSource::FunctionLogs => "function_logs",
            LogSource::Pooler => "supavisor_logs",
        }
    }
}

/// A bucket size for request counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interval {
    Minutes15,
    Minutes30,
    Hour1,
    Hours3,
    Day1,
    Days3,
    Days7,
}

impl Interval {
    fn word(self) -> &'static str {
        match self {
            Interval::Minutes15 => "15min",
            Interval::Minutes30 => "30min",
            Interval::Hour1 => "1hr",
            Interval::Hours3 => "3hr",
            Interval::Day1 => "1day",
            Interval::Days3 => "3day",
            Interval::Days7 => "7day",
        }
    }
}

/// Requests per service in one time bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestCount {
    pub time_ms: Option<i64>,
    pub auth: u64,
    pub realtime: u64,
    pub rest: u64,
    pub storage: u64,
}

/// One Prometheus sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub name: String,
    pub labels: Vec<(String, String)>,
    pub value: f64,
}

/// A Supabase client. Blocking: each call may take up to 15 seconds; run
/// them off the UI thread. `Send + Sync`; make one and share it so the
/// budgets and the rate-limit memory hold.
pub struct Supabase {
    api: Api,
    general: Budget,
    analytics: Budget,
    metrics: Budget,
}

impl Supabase {
    pub fn new() -> Supabase {
        Supabase::with(Https::new())
    }

    fn with(https: Https) -> Supabase {
        let minute = Duration::from_secs(60);
        Supabase {
            api: Api::new(https, wire::rate_limit),
            general: Budget::new(REQUESTS_PER_MINUTE, minute),
            analytics: Budget::new(ANALYTICS_PER_MINUTE, minute),
            metrics: Budget::new(METRICS_PER_MINUTE, minute),
        }
    }

    /// The rate-limit headers of the last answer.
    pub fn rate_limit(&self) -> Option<RateLimit> {
        self.api.rate_limit()
    }

    /// Checks a token before it is saved: who it belongs to (the profile,
    /// else the organisations), and whether it may list projects, read
    /// usage and read logs of `project` (or of the first project). Up to
    /// five requests. Fails with [`Error::ConnectAgain`] when Supabase
    /// does not accept the token. Supabase does not say when a token
    /// expires.
    pub fn check_token(&self, token: &Token, project: Option<&str>) -> Result<TokenCheck, Error> {
        if let Some(project) = project {
            check_id("project ref", project)?;
        }
        // https://supabase.com/docs/reference/api/v1-get-profile
        let owner = match self.get(token, "/v1/profile".into(), false) {
            Ok(response) => wire::parse_profile(&response)?,
            // A scoped token may not read the profile; its organisations
            // still name the owner.
            Err(Error::MissingPermission(_) | Error::NotFound) => {
                let response = self.get(token, "/v1/organizations".into(), false)?;
                wire::parse_organizations(&response)?.join(", ")
            }
            Err(error) => return Err(error),
        };
        let mut missing = Vec::new();
        let projects = match self.projects(token) {
            Ok(projects) => projects,
            Err(Error::MissingPermission(_)) => {
                missing.push("Projects (read)".to_owned());
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        let chosen = project
            .map(str::to_owned)
            .or_else(|| projects.first().map(|found| found.reference.clone()));
        if let Some(chosen) = chosen {
            // A ref from Supabase's answer goes into paths like one typed in.
            check_id("project ref", &chosen)?;
            let usage = format!(
                "{}/analytics/endpoints/usage.api-requests-count",
                base(&chosen)
            );
            if let Err(Error::MissingPermission(_)) = self.get(token, usage, true) {
                missing.push("Usage analytics (read)".to_owned());
            }
            // One edge log line of the last minute: the cheapest logs read.
            let now_ms = i64::try_from(now_epoch()).unwrap_or(i64::MAX / 1000) * 1000;
            let probe = Window::new(now_ms - 60_000, now_ms)?;
            if let Err(Error::MissingPermission(_)) =
                self.logs(token, &chosen, LogSource::Edge, probe, 1)
            {
                missing.push("Logs (read)".to_owned());
            }
        }
        Ok(TokenCheck {
            owner,
            expires_at_ms: None,
            missing,
        })
    }

    /// The projects the token reaches. The endpoint has no paging.
    /// https://supabase.com/docs/reference/api/v1-list-all-projects
    pub fn projects(&self, token: &Token) -> Result<Vec<Project>, Error> {
        wire::parse_projects(&self.get(token, "/v1/projects".into(), false)?)
    }

    /// The health of `services` of a project; Supabase waits up to 4
    /// seconds per check. Fails with [`Error::Invalid`] for an empty list.
    /// https://supabase.com/docs/reference/api/v1-get-services-health
    pub fn health(
        &self,
        token: &Token,
        project: &str,
        services: &[Service],
    ) -> Result<Vec<ServiceHealth>, Error> {
        check_id("project ref", project)?;
        if services.is_empty() {
            return Err(Error::Invalid("Choose at least one service.".into()));
        }
        let list: Vec<&str> = services.iter().map(|service| service.word()).collect();
        let path = format!(
            "{}/health?services={}&timeout_ms=4000",
            base(project),
            list.join(",")
        );
        wire::parse_health(&self.get(token, path, false)?)
    }

    /// The newest `limit` (1 to 1,000) log lines of one source in the
    /// window, oldest first; `more` when the limit was reached. The window
    /// may be at most 24 hours.
    /// https://supabase.com/docs/reference/api/v1-get-project-logs and
    /// https://supabase.com/docs/guides/observability/advanced-log-filtering
    pub fn logs(
        &self,
        token: &Token,
        project: &str,
        source: LogSource,
        window: Window,
        limit: usize,
    ) -> Result<Listed<LogLine>, Error> {
        check_id("project ref", project)?;
        let window = window.at_most(24 * HOUR_MS, "Supabase answers for up to 24 hours")?;
        let limit = limit.clamp(1, 1000);
        let path = format!(
            "{}/analytics/endpoints/logs?sql={}&iso_timestamp_start={}&iso_timestamp_end={}",
            base(project),
            encode(&log_sql(source, limit)),
            encode(&format_secs(window.from_ms())),
            encode(&format_secs(window.to_ms())),
        );
        let request = Request::get(Host::Supabase, path)?.max_body(4 * 1024 * 1024);
        let items = wire::parse_logs(&self.send(token, &request, true)?, source.table())?;
        let more = items.len() >= limit;
        Ok(Listed { items, more })
    }

    /// Requests per service in buckets over the interval.
    /// https://supabase.com/docs/reference/api/v1-get-project-usage-api-count
    pub fn request_counts(
        &self,
        token: &Token,
        project: &str,
        interval: Interval,
    ) -> Result<Vec<RequestCount>, Error> {
        check_id("project ref", project)?;
        let path = format!(
            "{}/analytics/endpoints/usage.api-counts?interval={}",
            base(project),
            interval.word()
        );
        wire::parse_counts(&self.get(token, path, true)?)
    }

    /// The project's total request count as Supabase reports it.
    /// https://supabase.com/docs/reference/api/v1-get-project-usage-request-count
    pub fn request_total(&self, token: &Token, project: &str) -> Result<u64, Error> {
        check_id("project ref", project)?;
        let path = format!(
            "{}/analytics/endpoints/usage.api-requests-count",
            base(project)
        );
        wire::parse_total(&self.get(token, path, true)?)
    }

    /// The project's metrics in Prometheus form (beta; the token needs the
    /// Logs read permission). A project that is not active and healthy is
    /// refused with [`Error::Rejected`].
    /// https://supabase.com/docs/guides/telemetry/metrics
    pub fn metrics(&self, token: &Token, project: &str) -> Result<Vec<Sample>, Error> {
        check_id("project ref", project)?;
        let path = format!("{}/analytics/endpoints/metrics", base(project));
        let request = Request::get(Host::Supabase, path)?
            .header("accept", "text/plain")?
            .max_body(4 * 1024 * 1024);
        let response = self.api.send(
            token,
            &request,
            &[&self.general, &self.metrics],
            wire::describe,
        )?;
        Ok(metrics::parse(&String::from_utf8_lossy(&response.body)))
    }

    fn get(&self, token: &Token, path: String, analytics: bool) -> Result<Response, Error> {
        self.send(token, &Request::get(Host::Supabase, path)?, analytics)
    }

    fn send(&self, token: &Token, request: &Request, analytics: bool) -> Result<Response, Error> {
        let budgets: &[&Budget] = if analytics {
            &[&self.general, &self.analytics]
        } else {
            &[&self.general]
        };
        self.api.send(token, request, budgets, wire::describe)
    }
}

impl Default for Supabase {
    fn default() -> Supabase {
        Supabase::new()
    }
}

fn base(project: &str) -> String {
    format!("/v1/projects/{project}")
}

/// The ClickHouse query for one source: the columns every source has, and
/// for the API gateway the request path and status, as in the
/// documentation's example.
fn log_sql(source: LogSource, limit: usize) -> String {
    let extra = if source == LogSource::Edge {
        ", log_attributes['request.path'] as path, toInt32OrZero(log_attributes['response.status_code']) as status"
    } else {
        ""
    };
    format!(
        "select id, timestamp, event_message, severity_text{extra} from logs where source = '{}' order by timestamp desc limit {limit}",
        source.table()
    )
}

#[cfg(test)]
mod tests;
