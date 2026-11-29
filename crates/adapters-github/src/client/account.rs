//! Account calls of the [`Client`]: who signed in, and which GitHub App
//! installations and repositories the user's token reaches. They are API
//! calls like the others, with the token as a Bearer header.

use super::{collect_pages, Client};
use crate::{account, Error, Installation, Repo, User};

impl Client {
    /// The user the token belongs to. Fails with [`Error::Unauthorized`]
    /// when the token is revoked or expired.
    /// GET /user
    pub fn user(&self, token: &str) -> Result<User, Error> {
        self.call(token, &account::user(), account::parse_user)
    }

    /// The installations of the GitHub App that the user can reach, up to
    /// 1,000; a longer list is cut. Each page is one request.
    /// GET /user/installations
    pub fn installations(&self, token: &str) -> Result<Vec<Installation>, Error> {
        collect_pages(|page| {
            self.call(
                token,
                &account::installations(page),
                account::parse_installations,
            )
        })
    }

    /// The repositories of one installation that the user can reach, up to
    /// 1,000; a longer list is cut. Each page is one request.
    /// GET /user/installations/{installation_id}/repositories
    pub fn installation_repos(
        &self,
        token: &str,
        installation_id: u64,
    ) -> Result<Vec<Repo>, Error> {
        collect_pages(|page| {
            self.call(
                token,
                &account::installation_repos(installation_id, page),
                account::parse_installation_repos,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::canned::{client, reply};
    use super::super::lock;
    use super::*;

    const TOKEN: &str = "ghu_test-user-token";

    fn repos(first_id: usize, count: usize) -> String {
        let items: Vec<String> = (first_id..first_id + count)
            .map(|id| {
                format!(
                    r#"{{"full_name":"octo-org/r{id}","private":false,"default_branch":"main"}}"#
                )
            })
            .collect();
        format!(
            r#"{{"total_count":0,"repositories":[{}]}}"#,
            items.join(",")
        )
    }

    #[test]
    fn the_user_call_sends_the_token_to_the_api() {
        let (client, canned) = client(vec![reply(200, &[], r#"{"login":"mona","id":7}"#)]);
        let user = client.user(TOKEN).unwrap();
        assert_eq!((user.login.as_str(), user.id), ("mona", 7));
        let seen = lock(&canned.seen);
        assert_eq!(seen[0].url, "https://api.github.com/user");
        assert_eq!(
            seen[0].header("authorization"),
            Some("Bearer ghu_test-user-token")
        );
    }

    #[test]
    fn a_revoked_user_token_is_unauthorized() {
        let (client, _) = client(vec![reply(401, &[], r#"{"message":"Bad credentials"}"#)]);
        assert_eq!(client.user(TOKEN), Err(Error::Unauthorized));
    }

    #[test]
    fn installations_follow_a_full_page_and_stop_at_a_short_one() {
        let item = r#"{"id":1,"account":{"login":"o"},"repository_selection":"all"}"#;
        let full = format!(r#"{{"installations":[{}]}}"#, vec![item; 100].join(","));
        let (client, canned) = client(vec![
            reply(200, &[], &full),
            reply(200, &[], r#"{"installations":[]}"#),
        ]);
        assert_eq!(client.installations(TOKEN).unwrap().len(), 100);
        let seen = lock(&canned.seen);
        assert_eq!(seen.len(), 2);
        assert_eq!(
            seen[1].url,
            "https://api.github.com/user/installations?per_page=100&page=2"
        );
    }

    #[test]
    fn installation_repositories_stop_after_a_thousand() {
        let pages = (0..10)
            .map(|page| reply(200, &[], &repos(page * 100, 100)))
            .collect();
        let (client, canned) = client(pages);
        let list = client.installation_repos(TOKEN, 42).unwrap();
        assert_eq!(list.len(), 1000);
        assert_eq!(list[999].full_name, "octo-org/r999");
        let seen = lock(&canned.seen);
        assert_eq!(seen.len(), 10);
        assert_eq!(
            seen[9].url,
            "https://api.github.com/user/installations/42/repositories?per_page=100&page=10"
        );
    }

    #[test]
    fn a_failing_page_fails_the_whole_list() {
        let (client, _) = client(vec![
            reply(200, &[], &repos(0, 100)),
            reply(500, &[], r#"{"message":"oops"}"#),
        ]);
        assert!(matches!(
            client.installation_repos(TOKEN, 1),
            Err(Error::Unexpected { status: 500, .. })
        ));
    }
}
