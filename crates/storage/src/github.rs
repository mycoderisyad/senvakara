//! GitHub accounts signed in through the GitHub App device flow (ADR-032,
//! point 2; schema v8). Only the login, GitHub's user id, the expiries and
//! opaque references into the OS credential store live here: the access
//! token and the refresh token never do (SECURITY §5). The app uses one
//! account today; rows are keyed by GitHub's user id so more can come later.

use crate::{new_id, Db, Result, StorageError};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

/// Longest GitHub login kept. GitHub allows 39 characters; the margin costs
/// nothing.
pub const MAX_GITHUB_LOGIN_LEN: usize = 100;

/// The credential-store references and expiries of one account's tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GithubTokenRefs {
    /// Reference of the user access token.
    pub access_ref: String,
    /// Reference of the refresh token; `None` when the App's tokens do not
    /// expire.
    pub refresh_ref: Option<String>,
    /// UNIX seconds at which the access token expires; `None` for never.
    pub expires_at: Option<u64>,
    /// UNIX seconds at which the refresh token expires; `None` for never or
    /// without a refresh token.
    pub refresh_expires_at: Option<u64>,
}

impl GithubTokenRefs {
    /// Every credential-store reference, so a caller can delete them all.
    pub fn refs(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.access_ref.as_str()).chain(self.refresh_ref.as_deref())
    }
}

/// A stored GitHub account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GithubAccountRecord {
    pub id: String,
    /// The GitHub login, such as `octocat`.
    pub login: String,
    /// GitHub's numeric user id; unique per row.
    pub user_id: u64,
    pub tokens: GithubTokenRefs,
    pub created_at: String,
    pub updated_at: String,
}

/// What a finished sign-in stores.
#[derive(Debug, Clone)]
pub struct GithubAccountSave {
    pub login: String,
    pub user_id: u64,
    pub tokens: GithubTokenRefs,
}

const SELECT: &str = "SELECT id, login, user_id, access_ref, refresh_ref, expires_at,
       refresh_expires_at, created_at, updated_at FROM github_accounts";

/// Expiries are kept as SQLite integers; a time past `i64::MAX` is "far
/// away" either way.
fn to_sql_time(value: Option<u64>) -> Option<i64> {
    value.map(|secs| i64::try_from(secs).unwrap_or(i64::MAX))
}

fn from_sql_time(value: Option<i64>) -> Option<u64> {
    value.map(|secs| u64::try_from(secs).unwrap_or(0))
}

fn map_row(r: &Row<'_>) -> rusqlite::Result<GithubAccountRecord> {
    Ok(GithubAccountRecord {
        id: r.get(0)?,
        login: r.get(1)?,
        user_id: u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
        tokens: GithubTokenRefs {
            access_ref: r.get(3)?,
            refresh_ref: r.get(4)?,
            expires_at: from_sql_time(r.get(5)?),
            refresh_expires_at: from_sql_time(r.get(6)?),
        },
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

fn check_refs(tokens: &GithubTokenRefs) -> Result<()> {
    let blank = |r: &str| r.trim().is_empty();
    if blank(&tokens.access_ref) || tokens.refresh_ref.as_deref().is_some_and(blank) {
        return Err(StorageError::Invalid(
            "a GitHub account needs the reference of its stored token".into(),
        ));
    }
    Ok(())
}

impl GithubAccountSave {
    fn validated(&self) -> Result<(String, i64)> {
        let login = self.login.trim().to_string();
        if login.is_empty()
            || login.chars().count() > MAX_GITHUB_LOGIN_LEN
            || login.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(StorageError::Invalid(
                "a GitHub login is one word of at most 100 characters".into(),
            ));
        }
        let user_id = i64::try_from(self.user_id)
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(|| StorageError::Invalid("the GitHub user id is not valid".into()))?;
        check_refs(&self.tokens)?;
        Ok((login, user_id))
    }
}

impl Db {
    /// Every stored account, the most recently added first. The app uses the
    /// first one today.
    pub fn list_github_accounts(&self) -> Result<Vec<GithubAccountRecord>> {
        let mut st = self
            .conn
            .prepare(&format!("{SELECT} ORDER BY created_at DESC, rowid DESC"))?;
        let rows = st
            .query_map([], map_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// One account; fails with [`StorageError::NotFound`] when it is gone.
    pub fn get_github_account(&self, id: &str) -> Result<GithubAccountRecord> {
        self.conn
            .query_row(&format!("{SELECT} WHERE id=?1"), [id], map_row)
            .optional()?
            .ok_or_else(|| StorageError::NotFound(format!("GitHub account {id}")))
    }

    /// Stores a finished sign-in. A row for the same GitHub user is updated
    /// in place (same id, new login and tokens), and its previous token
    /// references are returned so the caller can delete those secrets.
    pub fn upsert_github_account(
        &mut self,
        input: &GithubAccountSave,
    ) -> Result<(GithubAccountRecord, Option<GithubTokenRefs>)> {
        let (login, user_id) = input.validated()?;
        let t = &input.tokens;
        let tx = self.conn.transaction()?;
        let previous = tx
            .query_row(&format!("{SELECT} WHERE user_id=?1"), [user_id], map_row)
            .optional()?;
        let id = match &previous {
            Some(row) => {
                tx.execute(
                    "UPDATE github_accounts SET login=?2, access_ref=?3, refresh_ref=?4,
                            expires_at=?5, refresh_expires_at=?6,
                            updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                     WHERE id=?1",
                    params![
                        row.id,
                        login,
                        t.access_ref,
                        t.refresh_ref,
                        to_sql_time(t.expires_at),
                        to_sql_time(t.refresh_expires_at)
                    ],
                )?;
                row.id.clone()
            }
            None => {
                let id = new_id("github");
                tx.execute(
                    "INSERT INTO github_accounts(id, login, user_id, access_ref, refresh_ref,
                                                 expires_at, refresh_expires_at)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        id,
                        login,
                        user_id,
                        t.access_ref,
                        t.refresh_ref,
                        to_sql_time(t.expires_at),
                        to_sql_time(t.refresh_expires_at)
                    ],
                )?;
                id
            }
        };
        tx.commit()?;
        Ok((
            self.get_github_account(&id)?,
            previous.map(|row| row.tokens),
        ))
    }

    /// Points an account at a refreshed token pair, in one statement, and
    /// returns the references it replaced so the caller can delete them.
    pub fn update_github_tokens(
        &mut self,
        id: &str,
        tokens: &GithubTokenRefs,
    ) -> Result<GithubTokenRefs> {
        check_refs(tokens)?;
        let tx = self.conn.transaction()?;
        let previous = tx
            .query_row(&format!("{SELECT} WHERE id=?1"), [id], map_row)
            .optional()?
            .ok_or_else(|| StorageError::NotFound(format!("GitHub account {id}")))?;
        tx.execute(
            "UPDATE github_accounts SET access_ref=?2, refresh_ref=?3, expires_at=?4,
                    refresh_expires_at=?5, updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE id=?1",
            params![
                id,
                tokens.access_ref,
                tokens.refresh_ref,
                to_sql_time(tokens.expires_at),
                to_sql_time(tokens.refresh_expires_at)
            ],
        )?;
        tx.commit()?;
        Ok(previous.tokens)
    }

    /// Removes an account and returns its token references so the caller can
    /// delete those secrets; `None` when it was already gone.
    pub fn delete_github_account(&mut self, id: &str) -> Result<Option<GithubTokenRefs>> {
        let tx = self.conn.transaction()?;
        let previous = tx
            .query_row(&format!("{SELECT} WHERE id=?1"), [id], map_row)
            .optional()?;
        tx.execute("DELETE FROM github_accounts WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(previous.map(|row| row.tokens))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(n: u32) -> GithubTokenRefs {
        GithubTokenRefs {
            access_ref: format!("secret-access-{n}"),
            refresh_ref: Some(format!("secret-refresh-{n}")),
            expires_at: Some(1_800_000_000 + u64::from(n)),
            refresh_expires_at: Some(1_815_000_000),
        }
    }

    fn save(login: &str, user_id: u64, n: u32) -> GithubAccountSave {
        GithubAccountSave {
            login: login.into(),
            user_id,
            tokens: refs(n),
        }
    }

    #[test]
    fn a_second_sign_in_of_the_same_user_replaces_the_tokens_and_hands_back_the_old_ones() {
        let mut db = Db::open_in_memory().unwrap();
        let (first, previous) = db.upsert_github_account(&save("mona", 7, 1)).unwrap();
        assert_eq!(previous, None);
        assert_eq!(first.tokens, refs(1));
        assert_eq!(first.user_id, 7);

        let (second, previous) = db
            .upsert_github_account(&save("mona-renamed", 7, 2))
            .unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(second.login, "mona-renamed");
        assert_eq!(second.tokens, refs(2));
        assert_eq!(previous, Some(refs(1)));
        assert_eq!(db.list_github_accounts().unwrap(), vec![second]);
    }

    #[test]
    fn another_user_gets_a_row_of_its_own_listed_first() {
        let mut db = Db::open_in_memory().unwrap();
        db.upsert_github_account(&save("mona", 7, 1)).unwrap();
        let (hubot, _) = db.upsert_github_account(&save("hubot", 8, 2)).unwrap();
        let list = db.list_github_accounts().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0], hubot);
    }

    #[test]
    fn a_refresh_swaps_the_refs_and_returns_the_replaced_ones() {
        let mut db = Db::open_in_memory().unwrap();
        let (account, _) = db.upsert_github_account(&save("mona", 7, 1)).unwrap();
        let fresh = GithubTokenRefs {
            refresh_ref: None,
            refresh_expires_at: None,
            ..refs(2)
        };
        assert_eq!(
            db.update_github_tokens(&account.id, &fresh).unwrap(),
            refs(1)
        );
        assert_eq!(db.get_github_account(&account.id).unwrap().tokens, fresh);
        assert!(matches!(
            db.update_github_tokens("github-missing", &refs(3)),
            Err(StorageError::NotFound(_))
        ));
    }

    #[test]
    fn deleting_returns_the_refs_once_and_then_nothing() {
        let mut db = Db::open_in_memory().unwrap();
        let (account, _) = db.upsert_github_account(&save("mona", 7, 1)).unwrap();
        let gone = db.delete_github_account(&account.id).unwrap().unwrap();
        assert_eq!(
            gone.refs().collect::<Vec<_>>(),
            ["secret-access-1", "secret-refresh-1"]
        );
        assert_eq!(db.delete_github_account(&account.id).unwrap(), None);
        assert!(db.list_github_accounts().unwrap().is_empty());
        assert!(matches!(
            db.get_github_account(&account.id),
            Err(StorageError::NotFound(_))
        ));
    }

    #[test]
    fn bad_logins_ids_and_blank_refs_are_refused() {
        let mut db = Db::open_in_memory().unwrap();
        for login in ["", "two words", "line\nbreak"] {
            assert!(db.upsert_github_account(&save(login, 7, 1)).is_err());
        }
        assert!(db.upsert_github_account(&save("mona", 0, 1)).is_err());
        assert!(db
            .upsert_github_account(&save("mona", u64::MAX, 1))
            .is_err());
        let mut blank = save("mona", 7, 1);
        blank.tokens.access_ref = " ".into();
        assert!(db.upsert_github_account(&blank).is_err());
        assert!(db.list_github_accounts().unwrap().is_empty());
    }

    #[test]
    fn a_never_expiring_token_reads_back_without_expiries() {
        let mut db = Db::open_in_memory().unwrap();
        let input = GithubAccountSave {
            login: "mona".into(),
            user_id: 7,
            tokens: GithubTokenRefs {
                access_ref: "secret-a".into(),
                refresh_ref: None,
                expires_at: None,
                refresh_expires_at: None,
            },
        };
        let (account, _) = db.upsert_github_account(&input).unwrap();
        assert_eq!(account.tokens, input.tokens);
    }
}
