//! Security-alert calls of the [`Client`] (MON-IMPL-27): the open
//! Dependabot, code scanning and secret scanning alerts of a repository.
//! A refusal on the first page becomes an [`Alerts`] outcome; any other
//! failure stays an error.

use super::{Client, MAX_PAGES};
use crate::alerts::{
    self, Alerts, CodeScanningAlert, DependabotAlert, SecretScanningAlert, SCANNING_PAGE,
};
use crate::{Error, RepoName};

impl Client {
    /// The open Dependabot alerts, up to 500 (10 pages of 50, following
    /// the `Link` header's cursor). Needs the "Dependabot alerts" read
    /// permission.
    /// GET /repos/{owner}/{repo}/dependabot/alerts
    pub fn dependabot_alerts(
        &self,
        token: &str,
        repo: &RepoName,
    ) -> Result<Alerts<DependabotAlert>, Error> {
        let mut after: Option<String> = None;
        pages(
            |_| {
                let request = alerts::dependabot(repo, after.as_deref());
                let (batch, next) = self.call(token, &request, |response| {
                    Ok((
                        alerts::parse_dependabot(response)?,
                        alerts::next_cursor(response),
                    ))
                })?;
                let more = next.is_some() && !batch.is_empty() && next != after;
                after = next;
                Ok((batch, more))
            },
            alerts::dependabot_outcome,
        )
    }

    /// The open code scanning alerts, up to 1,000. Needs the "Code
    /// scanning alerts" read permission.
    /// GET /repos/{owner}/{repo}/code-scanning/alerts
    pub fn code_scanning_alerts(
        &self,
        token: &str,
        repo: &RepoName,
    ) -> Result<Alerts<CodeScanningAlert>, Error> {
        pages(
            |page| {
                let batch = self.call(
                    token,
                    &alerts::code_scanning(repo, page),
                    alerts::parse_code_scanning,
                )?;
                let full = batch.len() >= SCANNING_PAGE;
                Ok((batch, full))
            },
            alerts::code_scanning_outcome,
        )
    }

    /// The open secret scanning alerts, up to 1,000, with every secret
    /// hidden by GitHub (`hide_secret=true`). Needs the "Secret scanning
    /// alerts" read permission; GitHub also asks for a repository admin.
    /// GET /repos/{owner}/{repo}/secret-scanning/alerts
    pub fn secret_scanning_alerts(
        &self,
        token: &str,
        repo: &RepoName,
    ) -> Result<Alerts<SecretScanningAlert>, Error> {
        pages(
            |page| {
                let batch = self.call(
                    token,
                    &alerts::secret_scanning(repo, page),
                    alerts::parse_secret_scanning,
                )?;
                let full = batch.len() >= SCANNING_PAGE;
                Ok((batch, full))
            },
            alerts::secret_scanning_outcome,
        )
    }
}

/// Reads pages 1, 2, ... while `fetch` says another follows, up to
/// [`MAX_PAGES`]. A failure of the first page goes through `outcome`.
fn pages<T>(
    mut fetch: impl FnMut(usize) -> Result<(Vec<T>, bool), Error>,
    outcome: fn(Error) -> Result<Alerts<T>, Error>,
) -> Result<Alerts<T>, Error> {
    let mut items = Vec::new();
    for page in 1..=MAX_PAGES {
        match fetch(page) {
            Ok((batch, next)) => {
                items.extend(batch);
                if !next {
                    return Ok(Alerts::Listed { items, more: false });
                }
            }
            Err(error) if page == 1 => return outcome(error),
            Err(error) => return Err(error),
        }
    }
    Ok(Alerts::Listed { items, more: true })
}

#[cfg(test)]
mod tests {
    use super::super::canned::{client, reply};
    use super::super::lock;
    use super::*;

    const TOKEN: &str = "ghu_test-user-token";

    fn repo() -> RepoName {
        RepoName::parse("octo-org/site").unwrap()
    }

    fn dependabot_page(first: u64, count: u64) -> String {
        let items: Vec<String> = (first..first + count)
            .map(|number| {
                format!(
                    r#"{{"number":{number},"state":"open","security_advisory":{{"severity":"high","summary":"s"}}}}"#
                )
            })
            .collect();
        format!("[{}]", items.join(","))
    }

    #[test]
    fn dependabot_follows_the_link_cursor_and_asks_for_open_alerts() {
        let link = r#"<https://api.github.com/repositories/1/dependabot/alerts?per_page=50&after=Y3Vyc29yOnYyOpK0%3D>; rel="next""#;
        let (client, canned) = client(vec![
            reply(200, &[("link", link)], &dependabot_page(1, 50)),
            reply(200, &[], &dependabot_page(51, 3)),
        ]);
        let Alerts::Listed { items, more } = client.dependabot_alerts(TOKEN, &repo()).unwrap()
        else {
            panic!("expected a list");
        };
        assert_eq!((items.len(), more), (53, false));
        let seen = lock(&canned.seen);
        assert_eq!(
            seen[0].url,
            "https://api.github.com/repos/octo-org/site/dependabot/alerts?state=open&per_page=50"
        );
        assert_eq!(
            seen[1].url,
            "https://api.github.com/repos/octo-org/site/dependabot/alerts?state=open&per_page=50&after=Y3Vyc29yOnYyOpK0%3D"
        );
    }

    #[test]
    fn secret_scanning_hides_the_secret_and_pages_by_number() {
        let (client, canned) = client(vec![reply(200, &[], "[]")]);
        assert_eq!(
            client.secret_scanning_alerts(TOKEN, &repo()),
            Ok(Alerts::Listed {
                items: Vec::new(),
                more: false
            })
        );
        assert_eq!(
            lock(&canned.seen)[0].url,
            "https://api.github.com/repos/octo-org/site/secret-scanning/alerts?state=open&hide_secret=true&per_page=100&page=1"
        );
    }

    #[test]
    fn code_scanning_stops_after_ten_full_pages_and_says_there_is_more() {
        let item = r#"{"number":1,"state":"open","rule":{"id":"r"}}"#;
        let full = format!("[{}]", vec![item; 100].join(","));
        let (client, canned) = client((0..10).map(|_| reply(200, &[], &full)).collect());
        let Alerts::Listed { items, more } = client.code_scanning_alerts(TOKEN, &repo()).unwrap()
        else {
            panic!("expected a list");
        };
        assert_eq!((items.len(), more), (1000, true));
        assert!(lock(&canned.seen)[9].url.ends_with("&page=10"));
    }

    #[test]
    fn not_enabled_no_permission_and_needs_add_on_are_outcomes_not_errors() {
        let integration = r#"{"message":"Resource not accessible by integration"}"#;
        let other = r#"{"message":"Forbidden"}"#;
        let not_found = r#"{"message":"Not Found"}"#;
        let (client, _) = client(vec![
            reply(403, &[], other),
            reply(403, &[], integration),
            reply(404, &[], not_found),
            reply(403, &[], other),
            reply(403, &[], integration),
            reply(404, &[], not_found),
            reply(404, &[], not_found),
            reply(403, &[], integration),
        ]);
        let repo = repo();
        assert_eq!(
            client.dependabot_alerts(TOKEN, &repo),
            Ok(Alerts::NotEnabled)
        );
        assert_eq!(
            client.dependabot_alerts(TOKEN, &repo),
            Ok(Alerts::NoPermission)
        );
        assert_eq!(
            client.dependabot_alerts(TOKEN, &repo),
            Ok(Alerts::NoPermission)
        );
        assert_eq!(
            client.code_scanning_alerts(TOKEN, &repo),
            Ok(Alerts::NeedsAddOn)
        );
        assert_eq!(
            client.code_scanning_alerts(TOKEN, &repo),
            Ok(Alerts::NoPermission)
        );
        assert_eq!(
            client.code_scanning_alerts(TOKEN, &repo),
            Ok(Alerts::NotEnabled)
        );
        assert_eq!(
            client.secret_scanning_alerts(TOKEN, &repo),
            Ok(Alerts::NotEnabled)
        );
        assert_eq!(
            client.secret_scanning_alerts(TOKEN, &repo),
            Ok(Alerts::NoPermission)
        );
    }

    #[test]
    fn a_revoked_token_a_rate_limit_and_an_outage_stay_errors() {
        let (client, _) = client(vec![
            reply(401, &[], r#"{"message":"Bad credentials"}"#),
            reply(503, &[], r#"{"message":"Service unavailable"}"#),
            reply(
                403,
                &[("x-ratelimit-remaining", "0"), ("retry-after", "30")],
                "{}",
            ),
        ]);
        let repo = repo();
        assert_eq!(
            client.dependabot_alerts(TOKEN, &repo),
            Err(Error::Unauthorized)
        );
        assert!(matches!(
            client.code_scanning_alerts(TOKEN, &repo),
            Err(Error::Unexpected { status: 503, .. })
        ));
        assert_eq!(
            client.secret_scanning_alerts(TOKEN, &repo),
            Err(Error::RateLimited {
                retry_after_secs: 30
            })
        );
    }

    #[test]
    fn a_failure_after_the_first_page_is_an_error_not_an_outcome() {
        let item = r#"{"number":1,"state":"open","secret_type":"t"}"#;
        let full = format!("[{}]", vec![item; 100].join(","));
        let (client, _) = client(vec![
            reply(200, &[], &full),
            reply(404, &[], r#"{"message":"Not Found"}"#),
        ]);
        assert_eq!(
            client.secret_scanning_alerts(TOKEN, &repo()),
            Err(Error::NotFound)
        );
    }
}
