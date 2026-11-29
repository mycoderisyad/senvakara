//! The signed-in user, and the GitHub App installations and repositories the
//! user's token reaches: requests as plain data and their answers parsed.

use crate::wire::{get, json, one_line, unreadable, RepoWire, Request, Response, PER_PAGE};
use crate::{Error, Installation, Repo, User};
use serde::Deserialize;

/// GET /user
pub(crate) fn user() -> Request {
    get("/user".into())
}

/// GET /user/installations, one page.
pub(crate) fn installations(page: usize) -> Request {
    get(format!(
        "/user/installations?per_page={PER_PAGE}&page={page}"
    ))
}

/// GET /user/installations/{installation_id}/repositories, one page.
pub(crate) fn installation_repos(installation_id: u64, page: usize) -> Request {
    get(format!(
        "/user/installations/{installation_id}/repositories?per_page={PER_PAGE}&page={page}"
    ))
}

pub(crate) fn parse_user(response: &Response) -> Result<User, Error> {
    #[derive(Deserialize)]
    struct Wire {
        login: String,
        id: u64,
    }
    let wire: Wire = json(response)?;
    let login = one_line(&wire.login);
    if login.is_empty() {
        return Err(unreadable(response.status, "GitHub sent an empty login"));
    }
    Ok(User { login, id: wire.id })
}

pub(crate) fn parse_installations(response: &Response) -> Result<Vec<Installation>, Error> {
    #[derive(Deserialize)]
    struct Page {
        installations: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        id: u64,
        account: Option<Account>,
        repository_selection: Option<String>,
    }
    #[derive(Deserialize)]
    struct Account {
        login: Option<String>,
    }
    let page: Page = json(response)?;
    Ok(page
        .installations
        .into_iter()
        .map(|item| Installation {
            id: item.id,
            account: one_line(
                item.account
                    .and_then(|account| account.login)
                    .as_deref()
                    .unwrap_or_default(),
            ),
            all_repositories: item.repository_selection.as_deref() == Some("all"),
        })
        .collect())
}

pub(crate) fn parse_installation_repos(response: &Response) -> Result<Vec<Repo>, Error> {
    #[derive(Deserialize)]
    struct Page {
        repositories: Vec<RepoWire>,
    }
    let page: Page = json(response)?;
    Ok(page.repositories.into_iter().map(Repo::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Method;

    fn response(body: &str) -> Response {
        Response {
            status: 200,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn requests_ask_for_full_pages_of_the_user_lists() {
        assert_eq!(user().path, "/user");
        assert_eq!(user().method, Method::Get);
        assert_eq!(
            installations(2).path,
            "/user/installations?per_page=100&page=2"
        );
        assert_eq!(
            installation_repos(42, 1).path,
            "/user/installations/42/repositories?per_page=100&page=1"
        );
    }

    #[test]
    fn the_user_is_read_and_an_empty_login_is_refused() {
        let body = r#"{"login":"octo\u200bcat","id":583231,"name":"Mona"}"#;
        assert_eq!(
            parse_user(&response(body)),
            Ok(User {
                login: "octo cat".into(),
                id: 583231
            })
        );
        assert!(matches!(
            parse_user(&response(r#"{"login":" ","id":1}"#)),
            Err(Error::Unexpected { .. })
        ));
        assert!(parse_user(&response(r#"{"id":1}"#)).is_err());
    }

    #[test]
    fn installations_are_read_with_their_account_and_selection() {
        let body = r#"{"total_count":3,"installations":[
            {"id":1,"account":{"login":"octo-org"},"repository_selection":"all"},
            {"id":2,"account":{"login":"mona"},"repository_selection":"selected"},
            {"id":3,"account":null}]}"#;
        let list = parse_installations(&response(body)).unwrap();
        assert_eq!(
            list,
            vec![
                Installation {
                    id: 1,
                    account: "octo-org".into(),
                    all_repositories: true
                },
                Installation {
                    id: 2,
                    account: "mona".into(),
                    all_repositories: false
                },
                Installation {
                    id: 3,
                    account: String::new(),
                    all_repositories: false
                },
            ]
        );
        assert!(parse_installations(&response("[]")).is_err());
    }

    #[test]
    fn installation_repositories_are_read() {
        let body = r#"{"total_count":1,"repositories":[
            {"id":9,"full_name":"octo-org/site","private":true,"default_branch":"main"}]}"#;
        assert_eq!(
            parse_installation_repos(&response(body)),
            Ok(vec![Repo {
                full_name: "octo-org/site".into(),
                private: true,
                default_branch: "main".into()
            }])
        );
        assert!(parse_installation_repos(&response(r#"{"repositories":[{}]}"#)).is_err());
    }
}
