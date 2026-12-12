//! Security alerts of a repository (MON-IMPL-27): Dependabot, code scanning
//! and secret scanning, as requests and parsed answers. Field names and
//! statuses are from the REST pages:
//! https://docs.github.com/en/rest/dependabot/alerts#list-dependabot-alerts-for-a-repository
//! https://docs.github.com/en/rest/code-scanning/code-scanning#list-code-scanning-alerts-for-a-repository
//! https://docs.github.com/en/rest/secret-scanning/secret-scanning#list-secret-scanning-alerts-for-a-repository
//!
//! A feature that is off, a token without the permission, and a feature
//! that needs GitHub Advanced Security are outcomes ([`Alerts`]), not
//! errors. The pages document only the status codes; which message GitHub
//! sends with each is not documented, so the split of a 403 below rests on
//! GitHub's usual "Resource not accessible by ..." wording for a missing
//! permission.

use crate::wire::{get, json, one_line, repo_path, Request, Response};
use crate::{Error, RepoName};
use serde::Deserialize;

/// Dependabot alerts asked for per page. An alert carries its advisory's
/// full text, so pages stay well under the 1 MiB body limit.
pub(crate) const DEPENDABOT_PAGE: usize = 50;
/// Code and secret scanning alerts asked for per page (the maximum).
pub(crate) const SCANNING_PAGE: usize = 100;
/// Longest cursor taken from a `Link` header.
const CURSOR_MAX: usize = 512;

/// What a list of alerts came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Alerts<T> {
    /// The open alerts; `more` when the list was cut at the page limit.
    Listed { items: Vec<T>, more: bool },
    /// The feature is turned off for the repository, or (code scanning) it
    /// has never analysed it.
    NotEnabled,
    /// The token lacks the read permission for these alerts.
    NoPermission,
    /// The feature needs GitHub Advanced Security (code scanning on a
    /// private repository without it).
    NeedsAddOn,
}

/// An open Dependabot alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependabotAlert {
    pub number: u64,
    pub state: String,
    pub ecosystem: String,
    pub package: String,
    pub manifest: Option<String>,
    pub ghsa_id: Option<String>,
    pub cve_id: Option<String>,
    pub summary: String,
    /// `low`, `medium`, `high` or `critical`.
    pub severity: String,
    pub patched_version: Option<String>,
    /// The alert's page; empty unless it is on `https://github.com/`.
    pub url: String,
    /// ISO 8601, as GitHub sent it.
    pub created_at: Option<String>,
}

/// An open code scanning alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeScanningAlert {
    pub number: u64,
    pub state: String,
    pub rule_id: String,
    pub description: String,
    /// The rule's severity: `error`, `warning`, `note` or `none`.
    pub severity: Option<String>,
    /// `critical`, `high`, `medium` or `low` for security rules.
    pub security_severity: Option<String>,
    pub tool: Option<String>,
    pub path: Option<String>,
    pub line: Option<u64>,
    /// The Git reference of the newest instance, such as `refs/heads/main`.
    pub git_ref: Option<String>,
    pub url: String,
    pub created_at: Option<String>,
}

/// An open secret scanning alert. The secret itself is never asked for
/// (`hide_secret=true`) and never read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretScanningAlert {
    pub number: u64,
    pub state: String,
    pub secret_type: String,
    pub secret_type_name: Option<String>,
    /// `active`, `inactive` or `unknown`.
    pub validity: Option<String>,
    pub push_protection_bypassed: bool,
    pub url: String,
    pub created_at: Option<String>,
}

fn alerts_path(repo: &RepoName, what: &str) -> String {
    format!("{}/{what}", repo_path(repo))
}

/// GET .../dependabot/alerts, open ones, one page; `after` is a cursor
/// from the previous page's `Link` header (the endpoint has no `page`).
pub(crate) fn dependabot(repo: &RepoName, after: Option<&str>) -> Request {
    let mut path = format!(
        "{}?state=open&per_page={DEPENDABOT_PAGE}",
        alerts_path(repo, "dependabot/alerts")
    );
    if let Some(after) = after {
        path.push_str("&after=");
        path.push_str(after);
    }
    get(path)
}

/// GET .../code-scanning/alerts, open ones, one page.
pub(crate) fn code_scanning(repo: &RepoName, page: usize) -> Request {
    get(format!(
        "{}?state=open&per_page={SCANNING_PAGE}&page={page}",
        alerts_path(repo, "code-scanning/alerts")
    ))
}

/// GET .../secret-scanning/alerts, open ones, one page, secrets hidden.
pub(crate) fn secret_scanning(repo: &RepoName, page: usize) -> Request {
    get(format!(
        "{}?state=open&hide_secret=true&per_page={SCANNING_PAGE}&page={page}",
        alerts_path(repo, "secret-scanning/alerts")
    ))
}

/// The `after` cursor of the `rel="next"` link, kept exactly as encoded
/// there. A cursor with any character outside the URL-safe set is dropped,
/// which ends the list rather than sending text GitHub did not give.
pub(crate) fn next_cursor(response: &Response) -> Option<String> {
    let link = response.header("link")?;
    let next = link.split(',').find(|part| part.contains("rel=\"next\""))?;
    let url = next.split_once('<')?.1.split_once('>')?.0;
    let query = url.split_once('?')?.1;
    let cursor = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("after="))?;
    let plain = !cursor.is_empty()
        && cursor.len() <= CURSOR_MAX
        && cursor
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~%+/=".contains(&b));
    plain.then(|| cursor.to_owned())
}

/// Dependabot: the page documents 403 "Forbidden" and 404 "Resource not
/// found" only.
pub(crate) fn dependabot_outcome<T>(error: Error) -> Result<Alerts<T>, Error> {
    match error {
        Error::Forbidden(message) if lacks_permission(&message) => Ok(Alerts::NoPermission),
        Error::Forbidden(_) => Ok(Alerts::NotEnabled),
        Error::NotFound => Ok(Alerts::NoPermission),
        other => Err(other),
    }
}

/// Code scanning: 403 is documented as "GitHub Advanced Security is not
/// enabled for this repository"; 404 as "Resource not found", which is
/// read as no analysis yet.
pub(crate) fn code_scanning_outcome<T>(error: Error) -> Result<Alerts<T>, Error> {
    match error {
        Error::Forbidden(message) if lacks_permission(&message) => Ok(Alerts::NoPermission),
        Error::Forbidden(_) => Ok(Alerts::NeedsAddOn),
        Error::NotFound => Ok(Alerts::NotEnabled),
        other => Err(other),
    }
}

/// Secret scanning: 404 is documented as "Repository is public or secret
/// scanning is disabled for the repository"; a 403 is not documented and
/// is read as a missing permission.
pub(crate) fn secret_scanning_outcome<T>(error: Error) -> Result<Alerts<T>, Error> {
    match error {
        Error::Forbidden(_) => Ok(Alerts::NoPermission),
        Error::NotFound => Ok(Alerts::NotEnabled),
        other => Err(other),
    }
}

/// GitHub's wording for a token without the permission ("Resource not
/// accessible by integration" or "... by personal access token").
fn lacks_permission(message: &str) -> bool {
    message.to_ascii_lowercase().contains("not accessible by")
}

fn github_url(url: Option<String>) -> String {
    url.filter(|url| {
        url.starts_with("https://github.com/")
            && url.len() <= 2048
            && !url.chars().any(|c| c.is_control() || c.is_whitespace())
    })
    .unwrap_or_default()
}

fn text(value: Option<String>) -> Option<String> {
    value
        .map(|text| one_line(&text))
        .filter(|text| !text.is_empty())
}

pub(crate) fn parse_dependabot(response: &Response) -> Result<Vec<DependabotAlert>, Error> {
    #[derive(Deserialize)]
    struct Item {
        number: u64,
        state: Option<String>,
        dependency: Option<Dependency>,
        security_advisory: Option<Advisory>,
        security_vulnerability: Option<Vulnerability>,
        html_url: Option<String>,
        created_at: Option<String>,
    }
    #[derive(Deserialize)]
    struct Dependency {
        package: Option<Package>,
        manifest_path: Option<String>,
    }
    #[derive(Deserialize, Default)]
    struct Package {
        ecosystem: Option<String>,
        name: Option<String>,
    }
    #[derive(Deserialize, Default)]
    struct Advisory {
        ghsa_id: Option<String>,
        cve_id: Option<String>,
        summary: Option<String>,
        severity: Option<String>,
    }
    #[derive(Deserialize)]
    struct Vulnerability {
        severity: Option<String>,
        first_patched_version: Option<Patched>,
    }
    #[derive(Deserialize)]
    struct Patched {
        identifier: Option<String>,
    }
    let items: Vec<Item> = json(response)?;
    Ok(items
        .into_iter()
        .map(|item| {
            let (package, manifest) = item
                .dependency
                .map(|dependency| (dependency.package, dependency.manifest_path))
                .unwrap_or_default();
            let package = package.unwrap_or_default();
            let advisory = item.security_advisory.unwrap_or_default();
            let (vulnerable_severity, patched) = item
                .security_vulnerability
                .map(|found| (found.severity, found.first_patched_version))
                .unwrap_or_default();
            DependabotAlert {
                number: item.number,
                state: text(item.state).unwrap_or_default(),
                ecosystem: text(package.ecosystem).unwrap_or_default(),
                package: text(package.name).unwrap_or_default(),
                manifest: text(manifest),
                ghsa_id: text(advisory.ghsa_id),
                cve_id: text(advisory.cve_id),
                summary: text(advisory.summary).unwrap_or_default(),
                severity: text(advisory.severity.or(vulnerable_severity)).unwrap_or_default(),
                patched_version: text(patched.and_then(|patched| patched.identifier)),
                url: github_url(item.html_url),
                created_at: text(item.created_at),
            }
        })
        .collect())
}

pub(crate) fn parse_code_scanning(response: &Response) -> Result<Vec<CodeScanningAlert>, Error> {
    #[derive(Deserialize)]
    struct Item {
        number: u64,
        state: Option<String>,
        rule: Option<Rule>,
        tool: Option<Tool>,
        most_recent_instance: Option<Instance>,
        html_url: Option<String>,
        created_at: Option<String>,
    }
    #[derive(Deserialize, Default)]
    struct Rule {
        id: Option<String>,
        severity: Option<String>,
        security_severity_level: Option<String>,
        description: Option<String>,
    }
    #[derive(Deserialize)]
    struct Tool {
        name: Option<String>,
    }
    #[derive(Deserialize)]
    struct Instance {
        #[serde(rename = "ref")]
        git_ref: Option<String>,
        location: Option<Location>,
    }
    #[derive(Deserialize)]
    struct Location {
        path: Option<String>,
        start_line: Option<u64>,
    }
    let items: Vec<Item> = json(response)?;
    Ok(items
        .into_iter()
        .map(|item| {
            let rule = item.rule.unwrap_or_default();
            let (git_ref, location) = item
                .most_recent_instance
                .map(|instance| (instance.git_ref, instance.location))
                .unwrap_or_default();
            let (path, line) = location
                .map(|location| (location.path, location.start_line))
                .unwrap_or_default();
            CodeScanningAlert {
                number: item.number,
                state: text(item.state).unwrap_or_default(),
                rule_id: text(rule.id).unwrap_or_default(),
                description: text(rule.description).unwrap_or_default(),
                severity: text(rule.severity),
                security_severity: text(rule.security_severity_level),
                tool: text(item.tool.and_then(|tool| tool.name)),
                path: text(path),
                line,
                git_ref: text(git_ref),
                url: github_url(item.html_url),
                created_at: text(item.created_at),
            }
        })
        .collect())
}

/// The `secret` field is not in the shape below, so it is never read even
/// if GitHub sent it.
pub(crate) fn parse_secret_scanning(
    response: &Response,
) -> Result<Vec<SecretScanningAlert>, Error> {
    #[derive(Deserialize)]
    struct Item {
        number: u64,
        state: Option<String>,
        secret_type: Option<String>,
        secret_type_display_name: Option<String>,
        validity: Option<String>,
        push_protection_bypassed: Option<bool>,
        html_url: Option<String>,
        created_at: Option<String>,
    }
    let items: Vec<Item> = json(response)?;
    Ok(items
        .into_iter()
        .map(|item| SecretScanningAlert {
            number: item.number,
            state: text(item.state).unwrap_or_default(),
            secret_type: text(item.secret_type).unwrap_or_default(),
            secret_type_name: text(item.secret_type_display_name),
            validity: text(item.validity),
            push_protection_bypassed: item.push_protection_bypassed.unwrap_or(false),
            url: github_url(item.html_url),
            created_at: text(item.created_at),
        })
        .collect())
}

#[cfg(test)]
mod tests;
