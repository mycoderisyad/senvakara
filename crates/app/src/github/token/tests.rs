//! The token source's decision table and the refresh rules, with an
//! in-memory database, a fake credential store and a fake GitHub: no network
//! and no Credential Manager.

use super::*;
use senvakara_storage::GithubAccountSave;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

pub(crate) const NOW: u64 = 1_800_000_000;
const OLD_ACCESS: &str = "ghu_old-access-token";
const OLD_REFRESH: &str = "ghr_old-refresh-token";

/// A token for tests of code that only reads its kind and text.
pub(crate) fn test_token(source: TokenSource, secret: &str) -> GithubToken {
    GithubToken {
        source,
        secret: Secret::new(secret.to_string()),
    }
}

/// A credential store in memory. The put numbered `fail_put` (1-based,
/// counting every put) fails.
#[derive(Default)]
pub(crate) struct FakeVault {
    entries: Mutex<HashMap<String, String>>,
    puts: AtomicUsize,
    pub(crate) fail_put: Mutex<Option<usize>>,
}

impl FakeVault {
    pub(crate) fn value(&self, reference: &str) -> Option<String> {
        self.entries.lock().unwrap().get(reference).cloned()
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    pub(crate) fn remove(&self, reference: &str) {
        self.entries.lock().unwrap().remove(reference);
    }
}

impl Vault for FakeVault {
    fn put(&self, value: &str) -> CmdResult<String> {
        let n = self.puts.fetch_add(1, Ordering::SeqCst) + 1;
        if *self.fail_put.lock().unwrap() == Some(n) {
            return Err(CoreError::internal("credential store is full"));
        }
        let reference = format!("secret-{n}");
        self.entries
            .lock()
            .unwrap()
            .insert(reference.clone(), value.to_string());
        Ok(reference)
    }

    fn get(&self, reference: &str) -> CmdResult<Option<Secret>> {
        Ok(self.value(reference).map(Secret::new))
    }

    fn delete(&self, reference: &str) -> CmdResult<()> {
        self.remove(reference);
        Ok(())
    }
}

/// GitHub's refresh endpoint with queued answers. It waits `delay` inside
/// each call, so a second caller arrives while the first is still in it.
#[derive(Default)]
pub(crate) struct FakeApi {
    answers: Mutex<VecDeque<Result<Tokens, GhError>>>,
    pub(crate) seen: Mutex<Vec<String>>,
    delay: Duration,
}

impl FakeApi {
    fn answer(&self, answer: Result<Tokens, GhError>) {
        self.answers.lock().unwrap().push_back(answer);
    }

    fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl Refresher for FakeApi {
    fn refresh(&self, client_id: &str, refresh_token: &str) -> Result<Tokens, GhError> {
        assert_eq!(client_id, "Iv23test");
        self.seen.lock().unwrap().push(refresh_token.to_string());
        std::thread::sleep(self.delay);
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .expect("a refresh no answer was queued for")
    }
}

pub(crate) struct Fixture {
    pub(crate) db: Mutex<Db>,
    pub(crate) vault: FakeVault,
    api: FakeApi,
    lock: Mutex<()>,
    client_id: Option<&'static str>,
}

impl Fixture {
    pub(crate) fn new() -> Fixture {
        Fixture {
            db: Mutex::new(Db::open_in_memory().unwrap()),
            vault: FakeVault::default(),
            api: FakeApi::default(),
            lock: Mutex::new(()),
            client_id: Some("Iv23test"),
        }
    }

    pub(crate) fn env(&self) -> Env<'_> {
        Env {
            db: &self.db,
            vault: &self.vault,
            api: &self.api,
            lock: &self.lock,
            client_id: self.client_id,
        }
    }

    /// A signed-in account whose access token expires at `expires_at`.
    pub(crate) fn signed_in(&self, user_id: u64, expires_at: Option<u64>) -> GithubAccountRecord {
        let access_ref = self.vault.put(OLD_ACCESS).unwrap();
        let refresh_ref = self.vault.put(OLD_REFRESH).unwrap();
        let (account, _) = self
            .db
            .lock()
            .unwrap()
            .upsert_github_account(&GithubAccountSave {
                login: "mona".into(),
                user_id,
                tokens: GithubTokenRefs {
                    access_ref,
                    refresh_ref: Some(refresh_ref),
                    expires_at,
                    refresh_expires_at: Some(NOW + 180 * 86_400),
                },
            })
            .unwrap();
        account
    }

    pub(crate) fn accounts(&self) -> Vec<GithubAccountRecord> {
        self.db.lock().unwrap().list_github_accounts().unwrap()
    }
}

fn new_pair() -> Tokens {
    Tokens {
        access: "ghu_new-access-token".into(),
        refresh: Some("ghr_new-refresh-token".into()),
        expires_in_secs: Some(28_800),
        refresh_expires_in_secs: Some(15_897_600),
    }
}

#[test]
fn a_personal_token_wins_over_the_signed_in_account() {
    let fx = Fixture::new();
    fx.signed_in(7, Some(NOW - 1));
    let personal_ref = fx.vault.put("github_pat_personal").unwrap();
    let token = resolve(&fx.env(), Some(&personal_ref), NOW).unwrap();
    assert_eq!(token.source(), &TokenSource::Personal);
    assert_eq!(token.as_str(), "github_pat_personal");
    assert_eq!(fx.api.calls(), 0, "the expired account was not refreshed");
}

#[test]
fn a_fresh_account_token_is_used_as_it_is() {
    let fx = Fixture::new();
    fx.signed_in(7, Some(NOW + 3600));
    let token = resolve(&fx.env(), None, NOW).unwrap();
    assert_eq!(
        token.source(),
        &TokenSource::Account {
            login: "mona".into()
        }
    );
    assert_eq!(token.kind(), TokenKind::Account);
    assert_eq!(token.as_str(), OLD_ACCESS);
    assert_eq!(fx.api.calls(), 0);
}

#[test]
fn an_expiring_account_token_is_refreshed_stored_and_the_old_pair_deleted() {
    let fx = Fixture::new();
    let before = fx.signed_in(7, Some(NOW + 60));
    fx.api.answer(Ok(new_pair()));

    let token = resolve(&fx.env(), None, NOW).unwrap();
    assert_eq!(token.as_str(), "ghu_new-access-token");
    assert_eq!(*fx.api.seen.lock().unwrap(), [OLD_REFRESH]);

    let after = &fx.accounts()[0];
    assert_eq!(after.id, before.id);
    assert_eq!(after.tokens.expires_at, Some(NOW + 28_800));
    assert_eq!(after.tokens.refresh_expires_at, Some(NOW + 15_897_600));
    assert_eq!(
        fx.vault.value(&after.tokens.access_ref).as_deref(),
        Some("ghu_new-access-token")
    );
    assert_eq!(
        fx.vault
            .value(after.tokens.refresh_ref.as_deref().unwrap())
            .as_deref(),
        Some("ghr_new-refresh-token")
    );
    for old in before.tokens.refs() {
        assert_eq!(fx.vault.value(old), None, "{old} was not deleted");
    }
    assert_eq!(fx.vault.len(), 2);
}

#[test]
fn a_refused_refresh_signs_the_account_out_and_says_to_sign_in_again() {
    let fx = Fixture::new();
    fx.signed_in(7, Some(NOW - 10));
    fx.api
        .answer(Err(GhError::SignInAgain("bad_refresh_token".into())));
    let error = resolve(&fx.env(), None, NOW).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthenticated);
    assert!(
        error.message.contains("Sign in to GitHub again"),
        "{}",
        error.message
    );
    assert!(fx.accounts().is_empty());
    assert_eq!(fx.vault.len(), 0);
}

#[test]
fn a_network_failure_during_refresh_keeps_the_account_and_hides_the_token() {
    let fx = Fixture::new();
    fx.signed_in(7, Some(NOW - 10));
    fx.api.answer(Err(GhError::Network(format!(
        "reset while sending {OLD_REFRESH}"
    ))));
    let error = resolve(&fx.env(), None, NOW).unwrap_err();
    assert_eq!(error.code, ErrorCode::HostOffline);
    assert!(!error.message.contains(OLD_REFRESH), "{}", error.message);
    assert_eq!(fx.accounts().len(), 1);
    assert_eq!(fx.vault.len(), 2);
}

#[test]
fn with_nothing_configured_the_user_is_told_both_ways() {
    let fx = Fixture::new();
    let error = resolve(&fx.env(), None, NOW).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthenticated);
    assert_eq!(
        error.message,
        "Sign in to GitHub (Repository section of the node) or store a personal access token in the node."
    );
}

#[test]
fn a_personal_token_gone_from_the_store_is_named() {
    let fx = Fixture::new();
    let error = resolve(&fx.env(), Some("secret-missing"), NOW).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("personal access token"));
}

#[test]
fn an_account_whose_token_was_removed_by_hand_is_signed_out() {
    let fx = Fixture::new();
    let account = fx.signed_in(7, Some(NOW + 3600));
    fx.vault.remove(&account.tokens.access_ref);
    let error = resolve(&fx.env(), None, NOW).unwrap_err();
    assert!(error.message.contains("no longer in Credential Manager"));
    assert!(fx.accounts().is_empty());
    assert_eq!(fx.vault.len(), 0);
}

#[test]
fn two_callers_at_once_refresh_only_once_and_share_the_new_token() {
    let mut fx = Fixture::new();
    fx.api.delay = Duration::from_millis(150);
    fx.signed_in(7, Some(NOW + 60));
    fx.api.answer(Ok(new_pair()));
    let env = fx.env();
    let tokens: Vec<String> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..2)
            .map(|_| scope.spawn(|| resolve(&env, None, NOW).unwrap().as_str().to_string()))
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    assert_eq!(tokens, ["ghu_new-access-token", "ghu_new-access-token"]);
    assert_eq!(fx.api.calls(), 1);
    assert_eq!(fx.vault.len(), 2);
}

#[test]
fn a_new_pair_that_cannot_be_stored_ends_the_sign_in_without_orphans() {
    let fx = Fixture::new();
    fx.signed_in(7, Some(NOW - 10));
    // Puts 1 and 2 made the account; 3 is the new access token, 4 the new
    // refresh token.
    *fx.vault.fail_put.lock().unwrap() = Some(4);
    fx.api.answer(Ok(new_pair()));
    let error = resolve(&fx.env(), None, NOW).unwrap_err();
    assert_eq!(error.message, "credential store is full");
    assert!(fx.accounts().is_empty());
    assert_eq!(fx.vault.len(), 0);
}

#[test]
fn an_expiring_account_cannot_refresh_in_a_build_without_a_client_id() {
    let mut fx = Fixture::new();
    fx.client_id = None;
    fx.signed_in(7, Some(NOW - 10));
    let error = resolve(&fx.env(), None, NOW).unwrap_err();
    assert_eq!(error.code, ErrorCode::UnsupportedCapability);
    assert_eq!(fx.api.calls(), 0);
    assert_eq!(fx.accounts().len(), 1);
}

#[test]
fn the_token_never_shows_in_debug_output() {
    let token = test_token(TokenSource::Personal, "github_pat_visible");
    assert!(!format!("{token:?}").contains("github_pat_visible"));
}
