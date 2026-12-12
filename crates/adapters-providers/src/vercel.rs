//! Vercel (MON-IMPL-24): projects, deployments, build and runtime logs,
//! and project domains, read with a token the user pasted, on
//! `api.vercel.com` only.
//!
//! A Vercel token is scoped to an account, a team or one project and
//! cannot be made read-only (MONITORING §9.1); this module only reads.
//! Every call takes the team id when the token works for a team.
//!
//! Limits (https://vercel.com/docs/rest-api/rate-limits): per endpoint,
//! the lowest of those this module uses being 100 runtime-log reads per
//! minute. This module keeps to [`REQUESTS_PER_MINUTE`] for all its calls
//! together. Runtime logs are kept 1 hour on Hobby and 1 day on Pro
//! (https://vercel.com/docs/logs/runtime#limits).

mod wire;

use crate::api::{Api, Budget, RateLimit};
use crate::https::{Host, Https, Request, Response, Token};
use crate::model::{Deployment, Listed, LogLine, TokenCheck};
use crate::wire::check_id;
use crate::Error;
use std::time::Duration;

/// This module's request budget, below every per-endpoint limit it uses.
pub const REQUESTS_PER_MINUTE: usize = 50;
/// Projects read in one call (one page).
const PROJECTS_PAGE: usize = 100;
/// Deployments asked for per page.
const DEPLOYMENTS_PAGE: usize = 20;
/// Domains per page (the endpoint's documented maximum).
const DOMAINS_PAGE: usize = 100;
/// Pages read at most by one list call.
const MAX_PAGES: usize = 5;
/// How long the runtime-log stream is read.
const RUNTIME_LOG_WINDOW: Duration = Duration::from_secs(5);

/// A Vercel project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub name: String,
    /// The framework Vercel detected, such as `nextjs`.
    pub framework: Option<String>,
    /// Milliseconds since 1970.
    pub updated_ms: Option<i64>,
    /// The Git branch that deploys to production, for a linked repository.
    pub production_branch: Option<String>,
}

/// A domain of a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Domain {
    pub name: String,
    pub verified: bool,
    /// The domain this one redirects to, if it does.
    pub redirect: Option<String>,
}

/// A Vercel client. Blocking: each call may take up to 15 seconds and a
/// list call makes several; run them off the UI thread. `Send + Sync`;
/// make one and share it so the budget and the rate-limit memory hold.
pub struct Vercel {
    api: Api,
    budget: Budget,
}

impl Vercel {
    pub fn new() -> Vercel {
        Vercel::with(Https::new())
    }

    fn with(https: Https) -> Vercel {
        Vercel {
            api: Api::new(https, wire::rate_limit),
            budget: Budget::new(REQUESTS_PER_MINUTE, Duration::from_secs(60)),
        }
    }

    /// The rate-limit headers of the last answer.
    pub fn rate_limit(&self) -> Option<RateLimit> {
        self.api.rate_limit()
    }

    /// Checks a token before it is saved: who it belongs to, when it
    /// expires, and whether it can list the projects of `team` (or of the
    /// personal account). Three requests. Fails with
    /// [`Error::ConnectAgain`] when Vercel does not accept the token.
    pub fn check_token(&self, token: &Token, team: Option<&str>) -> Result<TokenCheck, Error> {
        // https://vercel.com/docs/rest-api/user/get-the-user
        let (owner, limited) = match self.get(token, scoped("/v2/user", &[], team)?) {
            Ok(response) => wire::parse_user(&response)?,
            // Any token may read at least the limited user, so a refusal
            // here means the token itself is not accepted.
            Err(Error::MissingPermission(_)) => return Err(Error::ConnectAgain),
            Err(error) => return Err(error),
        };
        // https://vercel.com/docs/rest-api/authentication/get-auth-token-metadata
        // ("current" names the token of the request itself).
        let expires_at_ms = match self.get(token, "/v5/user/tokens/current".into()) {
            Ok(response) => wire::parse_token_expiry(&response)?,
            Err(Error::ConnectAgain) => return Err(Error::ConnectAgain),
            Err(_) => None,
        };
        let mut missing = Vec::new();
        let probe = scoped("/v10/projects", &[("limit", "1".into())], team)?;
        match self.get(token, probe) {
            Ok(_) => {}
            Err(Error::MissingPermission(_) | Error::NotFound) => missing.push(
                "Projects of this scope (create the token for the team that owns them)".into(),
            ),
            Err(error) => return Err(error),
        }
        let owner = if limited {
            format!("{owner} (the token may not read the full account)")
        } else {
            owner
        };
        Ok(TokenCheck {
            owner,
            expires_at_ms,
            missing,
        })
    }

    /// The projects of the scope, up to 100 (one page); `more` says Vercel
    /// has others. The way to ask for the next page of this endpoint is
    /// not documented, so none is asked for.
    /// https://vercel.com/docs/rest-api/projects/retrieve-a-list-of-projects
    pub fn projects(&self, token: &Token, team: Option<&str>) -> Result<Listed<Project>, Error> {
        let path = scoped(
            "/v10/projects",
            &[("limit", PROJECTS_PAGE.to_string())],
            team,
        )?;
        let request = Request::get(Host::Vercel, path)?.max_body(4 * 1024 * 1024);
        let response = self.send(token, &request)?;
        let (items, more) = wire::parse_projects(&response, PROJECTS_PAGE)?;
        Ok(Listed { items, more })
    }

    /// The newest deployments of `project` (id or name), newest first, up
    /// to `max` (at most 100), following `pagination.next` as `until`.
    /// Fails with [`Error::Invalid`] for a malformed project.
    /// https://vercel.com/docs/rest-api/deployments/list-deployments
    pub fn deployments(
        &self,
        token: &Token,
        team: Option<&str>,
        project: &str,
        max: usize,
    ) -> Result<Listed<Deployment>, Error> {
        check_id("project", project)?;
        let max = max.clamp(1, MAX_PAGES * DEPLOYMENTS_PAGE);
        let mut items = Vec::new();
        let mut until: Option<i64> = None;
        for _ in 0..MAX_PAGES {
            let mut params = vec![
                ("projectId", project.to_owned()),
                ("limit", DEPLOYMENTS_PAGE.min(max - items.len()).to_string()),
            ];
            if let Some(until) = until {
                params.push(("until", until.to_string()));
            }
            let path = scoped("/v7/deployments", &params, team)?;
            let request = Request::get(Host::Vercel, path)?.max_body(2 * 1024 * 1024);
            let (batch, next) = wire::parse_deployments(&self.send(token, &request)?)?;
            let empty = batch.is_empty();
            items.extend(batch);
            // A cursor must go back in time, or the paging would not end.
            let older = |next: i64| until.is_none_or(|until| next < until);
            match next {
                Some(next) if !empty && items.len() < max && older(next) => until = Some(next),
                next => {
                    let more = next.is_some() && !empty;
                    items.truncate(max);
                    return Ok(Listed { items, more });
                }
            }
        }
        items.truncate(max);
        Ok(Listed { items, more: true })
    }

    /// The last `lines` lines (1 to 1,000) of a deployment's build log,
    /// oldest first. `deployment` is its id or host name.
    /// https://vercel.com/docs/rest-api/deployments/get-deployment-events
    pub fn build_log(
        &self,
        token: &Token,
        team: Option<&str>,
        deployment: &str,
        lines: usize,
    ) -> Result<Vec<LogLine>, Error> {
        check_id("deployment", deployment)?;
        let params = [
            ("direction", "backward".to_owned()),
            ("limit", lines.clamp(1, 1000).to_string()),
            ("follow", "0".to_owned()),
        ];
        let path = scoped(
            &format!("/v3/deployments/{deployment}/events"),
            &params,
            team,
        )?;
        let request = Request::get(Host::Vercel, path)?.max_body(4 * 1024 * 1024);
        let mut log = wire::parse_events(&self.send(token, &request)?)?;
        // Asked newest first, so the last lines are the ones kept.
        log.reverse();
        Ok(log)
    }

    /// Runtime log lines of a deployment: what the stream sends within 5
    /// seconds, up to 1 MiB; `more` says the read was cut there. Vercel
    /// documents no filter or limit for this endpoint, and keeps 1 hour on
    /// Hobby and 1 day on Pro.
    /// https://vercel.com/docs/rest-api/logs/get-logs-for-a-deployment
    pub fn runtime_logs(
        &self,
        token: &Token,
        team: Option<&str>,
        project: &str,
        deployment: &str,
    ) -> Result<Listed<LogLine>, Error> {
        check_id("project", project)?;
        check_id("deployment", deployment)?;
        let path = scoped(
            &format!("/v1/projects/{project}/deployments/{deployment}/runtime-logs"),
            &[],
            team,
        )?;
        let request = Request::get(Host::Vercel, path)?
            .header("accept", "application/stream+json")?
            .stream(RUNTIME_LOG_WINDOW);
        let response = self.send(token, &request)?;
        let items = response
            .body
            .split(|&byte| byte == b'\n')
            .filter_map(wire::parse_runtime_line)
            .collect();
        Ok(Listed {
            items,
            more: response.cut,
        })
    }

    /// The domains of `project` (id or name), up to 500, following
    /// `pagination.next` as `until`.
    /// https://vercel.com/docs/rest-api/projects/retrieve-project-domains-by-project-by-id-or-name
    pub fn domains(
        &self,
        token: &Token,
        team: Option<&str>,
        project: &str,
    ) -> Result<Listed<Domain>, Error> {
        check_id("project", project)?;
        let mut items = Vec::new();
        let mut until: Option<i64> = None;
        for _ in 0..MAX_PAGES {
            let mut params = vec![("limit", DOMAINS_PAGE.to_string())];
            if let Some(until) = until {
                params.push(("until", until.to_string()));
            }
            let path = scoped(&format!("/v9/projects/{project}/domains"), &params, team)?;
            let (batch, next) = wire::parse_domains(&self.get(token, path)?)?;
            let full = batch.len() >= DOMAINS_PAGE;
            items.extend(batch);
            match next {
                Some(next) if full && Some(next) != until => until = Some(next),
                _ => return Ok(Listed { items, more: false }),
            }
        }
        Ok(Listed { items, more: true })
    }

    fn get(&self, token: &Token, path: String) -> Result<Response, Error> {
        self.send(token, &Request::get(Host::Vercel, path)?)
    }

    fn send(&self, token: &Token, request: &Request) -> Result<Response, Error> {
        self.api
            .send(token, request, &[&self.budget], wire::describe)
    }
}

impl Default for Vercel {
    fn default() -> Vercel {
        Vercel::new()
    }
}

/// `base` with `params` and the team id as its query. Every value is
/// checked to be a plain id or number, so nothing needs encoding.
fn scoped(base: &str, params: &[(&str, String)], team: Option<&str>) -> Result<String, Error> {
    let mut path = base.to_owned();
    let mut separator = '?';
    for (name, value) in params {
        check_id(name, value)?;
        path.push(separator);
        path.push_str(&format!("{name}={value}"));
        separator = '&';
    }
    if let Some(team) = team {
        check_id("team id", team)?;
        path.push(separator);
        path.push_str(&format!("teamId={team}"));
    }
    Ok(path)
}

#[cfg(test)]
mod tests;
