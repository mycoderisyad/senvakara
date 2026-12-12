//! Cloudflare (MON-IMPL-25): Workers and Pages deployments, Workers and
//! zone analytics, firewall events and Workers Logs, read with an API token
//! the user pasted, on `api.cloudflare.com/client/v4` only.
//!
//! A token is read-only when only Read permissions are ticked
//! (MONITORING §9.1). Limits
//! (https://developers.cloudflare.com/fundamentals/api/reference/limits/,
//! https://developers.cloudflare.com/analytics/graphql-api/limits/): 1,200
//! REST requests and 300 GraphQL queries per 5 minutes per user; a 429
//! blocks calls for the next five minutes. This module keeps to half of
//! each: [`REQUESTS_PER_5_MIN`] and [`GRAPHQL_PER_5_MIN`] (a GraphQL query
//! counts against both). Grouped firewall events need Pro, so only single
//! events are read; Workers Logs keep 7 days.

mod analytics;
mod logs;
mod wire;

use self::wire::Page;
use crate::api::{Api, Budget, RateLimit};
use crate::https::{Host, Https, Request, Response, Token};
use crate::model::{DeployState, Deployment, Listed, LogLine, TokenCheck, Window};
use crate::wire::check_id;
use crate::Error;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// This module's REST budget, half of Cloudflare's 1,200 per 5 minutes.
pub const REQUESTS_PER_5_MIN: usize = 600;
/// This module's GraphQL budget, half of Cloudflare's 300 per 5 minutes.
pub const GRAPHQL_PER_5_MIN: usize = 150;
/// Pages read at most by one list call.
const MAX_PAGES: usize = 10;
/// Pages of Pages deployments read at most (the page size is not
/// documented).
const MAX_DEPLOYMENT_PAGES: usize = 3;
const DAY_MS: i64 = 86_400_000;

/// An account the token reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
}

/// A zone (a domain on Cloudflare).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    pub id: String,
    pub name: String,
    /// `initializing`, `pending`, `active` or `moved`.
    pub status: String,
    /// The plan's legacy id, such as `free`, when Cloudflare sends it
    /// (the field is marked deprecated).
    pub plan: Option<String>,
}

/// A Worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worker {
    pub id: Option<String>,
    /// The script name, used by the deployment, analytics and log calls.
    pub name: String,
    pub created_ms: Option<i64>,
    pub deployed_ms: Option<i64>,
}

/// A Pages project with its newest deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagesProject {
    pub name: String,
    /// The project's `*.pages.dev` name.
    pub subdomain: Option<String>,
    pub production_branch: Option<String>,
    pub latest: Option<Deployment>,
}

/// One row of Workers analytics: a time, a script and an outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerPoint {
    pub time_ms: Option<i64>,
    pub script: String,
    /// The invocation outcome, such as `success`.
    pub status: String,
    pub requests: u64,
    pub errors: u64,
    pub subrequests: u64,
    /// CPU time quantiles as Cloudflare reports them.
    pub cpu_time_p50: Option<f64>,
    pub cpu_time_p99: Option<f64>,
}

/// Zone traffic in one hour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrafficPoint {
    pub hour_ms: Option<i64>,
    pub requests: Option<u64>,
    pub visits: Option<u64>,
    pub bytes: Option<u64>,
}

/// One firewall event of a zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirewallEvent {
    pub time_ms: Option<i64>,
    /// What the firewall did, such as `block` or `log`.
    pub action: String,
    /// Which product acted, such as `waf`.
    pub source: String,
    pub client_ip: String,
    pub country: String,
    pub path: String,
    pub user_agent: String,
}

/// A Cloudflare client. Blocking: each call may take up to 15 seconds and
/// a list call makes several; run them off the UI thread. `Send + Sync`;
/// make one and share it so the budgets and the rate-limit memory hold.
pub struct Cloudflare {
    api: Api,
    rest: Budget,
    graphql: Budget,
}

impl Cloudflare {
    pub fn new() -> Cloudflare {
        Cloudflare::with(Https::new())
    }

    fn with(https: Https) -> Cloudflare {
        let window = Duration::from_secs(300);
        Cloudflare {
            api: Api::new(https, wire::rate_limit),
            rest: Budget::new(REQUESTS_PER_5_MIN, window),
            graphql: Budget::new(GRAPHQL_PER_5_MIN, window),
        }
    }

    /// The rate-limit headers of the last answer.
    pub fn rate_limit(&self) -> Option<RateLimit> {
        self.api.rate_limit()
    }

    /// Checks a token before it is saved: that it is active, which accounts
    /// it reaches (the owner shown), and which Read permissions the app
    /// needs were refused, by one small read of each kind on `account` (or
    /// the first account). Up to nine requests. Fails with
    /// [`Error::ConnectAgain`] when the token is not active.
    pub fn check_token(&self, token: &Token, account: Option<&str>) -> Result<TokenCheck, Error> {
        if let Some(account) = account {
            check_id("account id", account)?;
        }
        let expires_at_ms = self.verify(token, account)?;
        let accounts = self.accounts(token)?.items;
        let mut missing: Vec<String> = Vec::new();
        let chosen = account
            .map(str::to_owned)
            .or_else(|| accounts.first().map(|found| found.id.clone()));
        let owner = match accounts.len() {
            0 => "a token that reaches no account".to_owned(),
            1..=3 => names(&accounts),
            more => format!("{} and {} more", names(&accounts[..3]), more - 3),
        };
        let Some(chosen) = chosen else {
            missing.push("Account resources (include the account in the token)".into());
            return Ok(TokenCheck {
                owner,
                expires_at_ms,
                missing,
            });
        };
        // An id from Cloudflare's answer goes into paths like one typed in.
        check_id("account id", &chosen)?;
        // A refusal names a missing permission; a dead token ends the check;
        // anything else (no data, a plan limit) says nothing about it.
        let mut note = |result: Result<(), Error>, permission: &str| match result {
            Err(Error::MissingPermission(_)) => {
                missing.push(permission.to_owned());
                Ok(())
            }
            Err(Error::ConnectAgain) => Err(Error::ConnectAgain),
            _ => Ok(()),
        };
        let hour = recent(3_600_000)?;
        note(
            self.probe(
                token,
                &format!("{}/workers/workers?per_page=1", base(&chosen)),
            ),
            "Workers Scripts Read",
        )?;
        note(
            self.probe(
                token,
                &format!("{}/pages/projects?per_page=1", base(&chosen)),
            ),
            "Pages Read",
        )?;
        note(
            self.worker_analytics(token, &chosen, "senvakara-probe", hour)
                .map(drop),
            "Account Analytics Read",
        )?;
        note(
            self.worker_logs(token, &chosen, "senvakara-probe", recent(60_000)?, 1)
                .map(drop),
            "Workers Observability Read",
        )?;
        match self.zones(token, Some(&chosen)) {
            Ok(zones) => {
                if let Some(zone) = zones.items.first() {
                    note(
                        self.zone_traffic(token, &zone.id, hour).map(drop),
                        "Analytics Read (zone)",
                    )?;
                }
            }
            result => note(result.map(drop), "Zone Read")?,
        }
        Ok(TokenCheck {
            owner,
            expires_at_ms,
            missing,
        })
    }

    /// `GET /user/tokens/verify`, else for an account-owned token
    /// `GET /accounts/{id}/tokens/verify`
    /// (https://developers.cloudflare.com/api/resources/user/subresources/tokens/methods/verify/,
    /// https://developers.cloudflare.com/api/resources/accounts/subresources/tokens/methods/verify/).
    fn verify(&self, token: &Token, account: Option<&str>) -> Result<Option<i64>, Error> {
        let user = self.rest_get(token, "/client/v4/user/tokens/verify".into());
        let response = match (user, account) {
            (Ok(response), _) => response,
            (Err(Error::ConnectAgain), Some(account)) => {
                self.rest_get(token, format!("{}/tokens/verify", base(account)))?
            }
            (Err(error), _) => return Err(error),
        };
        let (status, expires) = wire::parse_verify(&response)?;
        if status != "active" {
            return Err(Error::ConnectAgain);
        }
        Ok(expires)
    }

    /// The accounts the token reaches, 50 a page.
    /// https://developers.cloudflare.com/api/resources/accounts/methods/list/
    pub fn accounts(&self, token: &Token) -> Result<Listed<Account>, Error> {
        self.pages(
            token,
            "/client/v4/accounts",
            Some(50),
            MAX_PAGES,
            wire::parse_accounts,
        )
    }

    /// The zones the token reaches, of one account when given, 50 a page.
    /// https://developers.cloudflare.com/api/resources/zones/methods/list/
    pub fn zones(&self, token: &Token, account: Option<&str>) -> Result<Listed<Zone>, Error> {
        let path = match account {
            Some(account) => {
                check_id("account id", account)?;
                format!("/client/v4/zones?account.id={account}")
            }
            None => "/client/v4/zones".into(),
        };
        self.pages(token, &path, Some(50), MAX_PAGES, wire::parse_zones)
    }

    /// The Workers of an account, newest deployed first, 100 a page. The
    /// older `/workers/scripts` list is marked deprecated, so this uses
    /// `/workers/workers`.
    /// https://developers.cloudflare.com/api/resources/workers/subresources/beta/subresources/workers/methods/list/
    pub fn workers(&self, token: &Token, account: &str) -> Result<Listed<Worker>, Error> {
        check_id("account id", account)?;
        let path = format!("{}/workers/workers", base(account));
        self.pages(token, &path, Some(100), MAX_PAGES, wire::parse_workers)
    }

    /// The deployments of a Worker, newest first; the first serves traffic
    /// and is [`DeployState::Ready`], the others are `Other("previous")`.
    /// https://developers.cloudflare.com/api/resources/workers/subresources/scripts/subresources/deployments/methods/list/
    pub fn worker_deployments(
        &self,
        token: &Token,
        account: &str,
        script: &str,
    ) -> Result<Listed<Deployment>, Error> {
        check_id("account id", account)?;
        check_id("Worker name", script)?;
        let path = format!("{}/workers/scripts/{script}/deployments", base(account));
        let mut list = self.pages(
            token,
            &path,
            Some(100),
            MAX_PAGES,
            wire::parse_worker_deployments,
        )?;
        if let Some(first) = list.items.first_mut() {
            first.state = DeployState::Ready;
        }
        Ok(list)
    }

    /// The Pages projects of an account, each with its newest deployment,
    /// 10 a page (the endpoint's maximum).
    /// https://developers.cloudflare.com/api/resources/pages/subresources/projects/methods/list/
    pub fn pages_projects(
        &self,
        token: &Token,
        account: &str,
    ) -> Result<Listed<PagesProject>, Error> {
        check_id("account id", account)?;
        let path = format!("{}/pages/projects", base(account));
        self.pages(
            token,
            &path,
            Some(10),
            MAX_PAGES,
            wire::parse_pages_projects,
        )
    }

    /// The deployments of a Pages project, newest first, up to three pages.
    /// https://developers.cloudflare.com/api/resources/pages/subresources/projects/subresources/deployments/methods/list/
    pub fn pages_deployments(
        &self,
        token: &Token,
        account: &str,
        project: &str,
    ) -> Result<Listed<Deployment>, Error> {
        check_id("account id", account)?;
        check_id("Pages project", project)?;
        let path = format!("{}/pages/projects/{project}/deployments", base(account));
        self.pages(
            token,
            &path,
            None,
            MAX_DEPLOYMENT_PAGES,
            wire::parse_pages_deployments,
        )
    }

    /// Requests, errors, subrequests and CPU-time quantiles of one Worker,
    /// up to 1,000 rows, oldest first. The window may be at most 31 days.
    pub fn worker_analytics(
        &self,
        token: &Token,
        account: &str,
        script: &str,
        window: Window,
    ) -> Result<Vec<WorkerPoint>, Error> {
        check_id("account id", account)?;
        check_id("Worker name", script)?;
        let window = window.at_most(31 * DAY_MS, "Cloudflare answers for up to one month")?;
        let body = analytics::workers_body(account, script, window);
        analytics::parse_workers(&self.graphql(token, body)?)
    }

    /// Requests, visits and bytes of a zone per hour, up to 1,000 hours,
    /// oldest first. The window may be at most 30 days.
    pub fn zone_traffic(
        &self,
        token: &Token,
        zone: &str,
        window: Window,
    ) -> Result<Vec<TrafficPoint>, Error> {
        check_id("zone id", zone)?;
        let window = window.at_most(30 * DAY_MS, "Cloudflare answers for up to 30 days")?;
        analytics::parse_traffic(&self.graphql(token, analytics::traffic_body(zone, window))?)
    }

    /// The newest 100 firewall events of a zone in the window, newest
    /// first. The window may be at most 30 days.
    pub fn firewall_events(
        &self,
        token: &Token,
        zone: &str,
        window: Window,
    ) -> Result<Vec<FirewallEvent>, Error> {
        check_id("zone id", zone)?;
        let window = window.at_most(30 * DAY_MS, "Cloudflare answers for up to 30 days")?;
        analytics::parse_firewall(&self.graphql(token, analytics::firewall_body(zone, window))?)
    }

    /// The newest `limit` (1 to 2,000) Workers Logs events of one Worker in
    /// the window, oldest first; `more` when the limit was reached. Logs
    /// are kept 7 days, so the window may be at most 7 days.
    pub fn worker_logs(
        &self,
        token: &Token,
        account: &str,
        script: &str,
        window: Window,
        limit: usize,
    ) -> Result<Listed<LogLine>, Error> {
        check_id("account id", account)?;
        check_id("Worker name", script)?;
        let window = window.at_most(7 * DAY_MS, "Workers Logs are kept 7 days")?;
        let limit = limit.clamp(1, logs::MAX_EVENTS);
        let path = format!("{}/workers/observability/telemetry/query", base(account));
        let request = Request::post(
            Host::Cloudflare,
            path,
            "application/json",
            logs::query_body(script, window, limit),
        )?
        .max_body(4 * 1024 * 1024);
        let items = logs::parse(&self.send(token, &request, false)?)?;
        let more = items.len() >= limit;
        Ok(Listed { items, more })
    }

    /// Reads pages 1, 2, ... of a list, `per_page` items each when given,
    /// until `result_info.total_pages` (or a short page) says it is the
    /// last, and at most `max_pages`.
    fn pages<T>(
        &self,
        token: &Token,
        base: &str,
        per_page: Option<usize>,
        max_pages: usize,
        parse: fn(&Response) -> Page<T>,
    ) -> Result<Listed<T>, Error> {
        let separator = if base.contains('?') { '&' } else { '?' };
        let mut items = Vec::new();
        for page in 1..=max_pages {
            let path = match per_page {
                Some(size) => format!("{base}{separator}page={page}&per_page={size}"),
                None => format!("{base}{separator}page={page}"),
            };
            let (batch, info) = parse(&self.rest_get(token, path)?)?;
            let got = batch.len();
            items.extend(batch);
            let last = match info.and_then(|info| info.total_pages) {
                Some(total) => i64::try_from(page).unwrap_or(i64::MAX) >= total,
                None => per_page.map_or(got == 0, |size| got < size),
            };
            if last || got == 0 {
                return Ok(Listed { items, more: false });
            }
        }
        Ok(Listed { items, more: true })
    }

    /// A one-item read that only shows whether a permission is there.
    fn probe(&self, token: &Token, path: &str) -> Result<(), Error> {
        self.rest_get(token, path.to_owned()).map(drop)
    }

    fn rest_get(&self, token: &Token, path: String) -> Result<Response, Error> {
        let request = Request::get(Host::Cloudflare, path)?.max_body(4 * 1024 * 1024);
        self.send(token, &request, false)
    }

    fn graphql(&self, token: &Token, body: String) -> Result<Response, Error> {
        let request = Request::post(Host::Cloudflare, analytics::PATH, "application/json", body)?
            .max_body(4 * 1024 * 1024);
        self.send(token, &request, true)
    }

    fn send(&self, token: &Token, request: &Request, graphql: bool) -> Result<Response, Error> {
        let budgets: &[&Budget] = if graphql {
            &[&self.rest, &self.graphql]
        } else {
            &[&self.rest]
        };
        self.api.send(token, request, budgets, wire::describe)
    }
}

impl Default for Cloudflare {
    fn default() -> Cloudflare {
        Cloudflare::new()
    }
}

fn base(account: &str) -> String {
    format!("/client/v4/accounts/{account}")
}

fn names(accounts: &[Account]) -> String {
    accounts
        .iter()
        .map(|account| account.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The window from `span_ms` ago until now.
fn recent(span_ms: i64) -> Result<Window, Error> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0);
    Window::new(now - span_ms, now)
}

#[cfg(test)]
mod tests;
