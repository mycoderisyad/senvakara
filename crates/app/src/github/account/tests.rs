//! Saving a finished sign-in, signing out and the picker rows, with the
//! token source's fakes: no network and no Credential Manager.

use super::super::token::tests::{Fixture, NOW};
use super::*;
use senvakara_adapters_github::Tokens;

fn approved() -> FreshTokens {
    FreshTokens::from(Tokens {
        access: "ghu_signed-in-access".into(),
        refresh: Some("ghr_signed-in-refresh".into()),
        expires_in_secs: Some(28_800),
        refresh_expires_in_secs: Some(15_897_600),
    })
}

fn mona() -> User {
    User {
        login: "mona".into(),
        id: 7,
    }
}

#[test]
fn a_finished_sign_in_keeps_both_tokens_and_the_expiries() {
    let fx = Fixture::new();
    let account = store_signin(&fx.env(), approved(), &mona(), NOW).unwrap();
    assert_eq!((account.login.as_str(), account.user_id), ("mona", 7));
    assert_eq!(
        fx.vault.value(&account.tokens.access_ref).as_deref(),
        Some("ghu_signed-in-access")
    );
    assert_eq!(
        fx.vault
            .value(account.tokens.refresh_ref.as_deref().unwrap())
            .as_deref(),
        Some("ghr_signed-in-refresh")
    );
    assert_eq!(account.tokens.expires_at, Some(NOW + 28_800));
    let shown = view(&account);
    assert_eq!(shown.login, "mona");
    assert_eq!(shown.signed_in_until, Some(NOW + 15_897_600));
}

#[test]
fn signing_in_again_replaces_the_old_tokens_and_deletes_them() {
    let fx = Fixture::new();
    let first = store_signin(&fx.env(), approved(), &mona(), NOW).unwrap();
    let second = store_signin(&fx.env(), approved(), &mona(), NOW + 10).unwrap();
    assert_eq!(second.id, first.id);
    for old in first.tokens.refs() {
        assert_eq!(fx.vault.value(old), None, "{old} was not deleted");
    }
    assert_eq!(fx.vault.len(), 2);
}

#[test]
fn another_user_signing_in_signs_the_first_one_out() {
    let fx = Fixture::new();
    store_signin(&fx.env(), approved(), &mona(), NOW).unwrap();
    let hubot = User {
        login: "hubot".into(),
        id: 8,
    };
    let account = store_signin(&fx.env(), approved(), &hubot, NOW).unwrap();
    assert_eq!(fx.accounts(), vec![account]);
    assert_eq!(fx.vault.len(), 2);
}

#[test]
fn a_sign_in_that_cannot_be_saved_leaves_no_secret_behind() {
    let fx = Fixture::new();
    // The refresh token (second put) cannot be stored.
    *fx.vault.fail_put.lock().unwrap() = Some(2);
    assert!(store_signin(&fx.env(), approved(), &mona(), NOW).is_err());
    assert_eq!(fx.vault.len(), 0);
    assert!(fx.accounts().is_empty());

    // The row is refused after both secrets were stored.
    let fx = Fixture::new();
    let nobody = User {
        login: String::new(),
        id: 9,
    };
    assert!(store_signin(&fx.env(), approved(), &nobody, NOW).is_err());
    assert_eq!(fx.vault.len(), 0);
    assert!(fx.accounts().is_empty());
}

#[test]
fn signing_out_twice_or_with_a_token_already_gone_is_fine() {
    let fx = Fixture::new();
    let account = store_signin(&fx.env(), approved(), &mona(), NOW).unwrap();
    fx.vault.remove(&account.tokens.access_ref);
    sign_out_all(&fx.env()).unwrap();
    assert!(fx.accounts().is_empty());
    assert_eq!(fx.vault.len(), 0);
    sign_out_all(&fx.env()).unwrap();
}

#[test]
fn the_account_view_holds_no_token_or_reference() {
    let fx = Fixture::new();
    let account = store_signin(&fx.env(), approved(), &mona(), NOW).unwrap();
    let shown = format!("{:?}", view(&account));
    for hidden in [
        "ghu_signed-in-access",
        "ghr_signed-in-refresh",
        account.tokens.access_ref.as_str(),
    ] {
        assert!(!shown.contains(hidden), "{shown}");
    }
}

#[test]
fn picker_rows_are_sorted_by_name_and_listed_once() {
    let repo = |name: &str| Repo {
        full_name: name.into(),
        private: false,
        default_branch: "main".into(),
    };
    let rows = repo_choices(vec![
        repo("octo-org/zeta"),
        repo("Octo-Org/Alpha"),
        repo("octo-org/alpha"),
        repo("mona/blog"),
    ]);
    let names: Vec<&str> = rows.iter().map(|r| r.full_name.as_str()).collect();
    assert_eq!(names, ["mona/blog", "Octo-Org/Alpha", "octo-org/zeta"]);
}
