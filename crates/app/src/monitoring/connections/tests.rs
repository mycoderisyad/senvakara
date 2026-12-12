//! Connections against a fake credential store and fake provider calls:
//! the pass line of MON-IMPL-23 (the token is in the credential store
//! only; a wrong or revoked token ends in "connect again"; removing a
//! connection deletes its secret) and the token never showing up in any
//! outcome, error or `Debug` output.

use std::collections::HashMap;
use std::sync::Mutex;

use senvakara_adapters_providers::https::Token;
use senvakara_adapters_providers::{Error as PError, TokenCheck};
use senvakara_core::ErrorCode;
use senvakara_storage::Db;
use zeroize::Zeroizing;

use super::*;
use crate::monitoring::providers::ProviderApi;

pub(crate) const TOKEN: &str = "vcp_TestTokenValue1234567890";
const NOW: i64 = 1_800_000_000_000;

/// A credential store in memory that can be told to fail.
#[derive(Default)]
pub(crate) struct FakeVault {
    pub entries: Mutex<HashMap<String, String>>,
    pub refuse_delete: Mutex<bool>,
}

impl Vault for FakeVault {
    fn put(&self, name: &str, value: &str) -> CmdResult<()> {
        self.entries
            .lock()
            .unwrap()
            .insert(name.into(), value.into());
        Ok(())
    }

    fn get(&self, name: &str) -> CmdResult<Option<Zeroizing<String>>> {
        Ok(self
            .entries
            .lock()
            .unwrap()
            .get(name)
            .cloned()
            .map(Zeroizing::new))
    }

    fn delete(&self, name: &str) -> CmdResult<()> {
        if *self.refuse_delete.lock().unwrap() {
            return Err(CoreError::new(
                ErrorCode::InternalError,
                "credential store error: access denied",
            ));
        }
        self.entries.lock().unwrap().remove(name);
        Ok(())
    }
}

/// Provider checks that answer what `answer` says for the token they get.
pub(crate) struct FakeCheck {
    pub answer: Mutex<Result<TokenCheck, PError>>,
}

impl FakeCheck {
    pub(crate) fn accepting() -> FakeCheck {
        FakeCheck {
            answer: Mutex::new(Ok(TokenCheck {
                owner: "octo-team".into(),
                expires_at_ms: Some(NOW + 3 * 86_400_000),
                missing: Vec::new(),
            })),
        }
    }
}

impl ProviderApi for FakeCheck {
    fn check(
        &self,
        _kind: ProviderKind,
        _token: &Token,
        _scope: Option<&str>,
    ) -> Result<TokenCheck, PError> {
        self.answer.lock().unwrap().clone()
    }
}

fn env<'a>(db: &'a Mutex<Db>, vault: &'a FakeVault, api: &'a FakeCheck) -> Env<'a> {
    Env { db, vault, api }
}

fn stored_rows(db: &Mutex<Db>) -> usize {
    db.lock().unwrap().list_connections().unwrap().len()
}

#[test]
fn an_accepted_token_is_kept_in_the_credential_store_only() {
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let vault = FakeVault::default();
    let api = FakeCheck::accepting();
    let added = add(
        &env(&db, &vault, &api),
        ProviderKind::Vercel,
        "Work team",
        Some("team_abc"),
        &format!("  {TOKEN}\n"),
        NOW,
    )
    .unwrap();
    assert_eq!(added.state, ConnectionState::Ok);
    assert_eq!(added.scope.as_deref(), Some("team_abc"));
    let entries = vault.entries.lock().unwrap().clone();
    assert_eq!(
        entries,
        HashMap::from([(secret_name(&added.id), TOKEN.to_string())])
    );
    // Nothing in the database holds the token.
    let row = db.lock().unwrap().get_connection(&added.id).unwrap();
    assert!(!format!("{row:?}").contains(TOKEN));
}

#[test]
fn a_wrong_or_revoked_token_ends_in_connect_again_and_is_not_kept() {
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let vault = FakeVault::default();
    let api = FakeCheck::accepting();
    *api.answer.lock().unwrap() = Err(PError::ConnectAgain);
    let checked = check(
        &env(&db, &vault, &api),
        ProviderKind::Cloudflare,
        None,
        TOKEN,
        NOW,
    )
    .unwrap();
    assert!(matches!(checked, CheckOutcome::ConnectAgain { .. }));
    let error = add(
        &env(&db, &vault, &api),
        ProviderKind::Cloudflare,
        "Account",
        None,
        TOKEN,
        NOW,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("connect again"), "{}", error.message);
    assert!(vault.entries.lock().unwrap().is_empty());
    assert_eq!(stored_rows(&db), 0);
}

#[test]
fn a_token_revoked_after_saving_turns_the_connection_to_connect_again() {
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let vault = FakeVault::default();
    let api = FakeCheck::accepting();
    let added = add(
        &env(&db, &vault, &api),
        ProviderKind::Supabase,
        "Personal",
        None,
        TOKEN,
        NOW,
    )
    .unwrap();
    *api.answer.lock().unwrap() = Err(PError::ConnectAgain);
    let after = recheck(&env(&db, &vault, &api), &added.id, NOW).unwrap();
    assert_eq!(after.state, ConnectionState::ConnectAgain);
    assert!(after.sentence.contains("connect again"));

    // A secret removed by hand from Credential Manager says the same.
    *api.answer.lock().unwrap() = FakeCheck::accepting().answer.into_inner().unwrap();
    vault.entries.lock().unwrap().clear();
    let gone = recheck(&env(&db, &vault, &api), &added.id, NOW).unwrap();
    assert_eq!(gone.state, ConnectionState::ConnectAgain);

    // Connect again with a token the provider accepts.
    let back = reconnect(&env(&db, &vault, &api), &added.id, "sbp_new_token_123", NOW).unwrap();
    assert_eq!(back.state, ConnectionState::Ok);
    assert_eq!(
        vault
            .entries
            .lock()
            .unwrap()
            .get(&secret_name(&added.id))
            .map(String::as_str),
        Some("sbp_new_token_123")
    );
}

#[test]
fn a_stored_note_loses_what_looks_like_a_secret() {
    let refused = CheckOutcome::Refused {
        sentence: "The provider refused it (password=hunter2).".into(),
    };
    let (_, note) = stored(&refused);
    assert!(!note.unwrap().contains("hunter2"));
}

#[test]
fn missing_permissions_are_saved_and_named() {
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let vault = FakeVault::default();
    let api = FakeCheck::accepting();
    *api.answer.lock().unwrap() = Ok(TokenCheck {
        owner: "Acme".into(),
        expires_at_ms: None,
        missing: vec!["Pages Read".into(), "Zone Read".into()],
    });
    let added = add(
        &env(&db, &vault, &api),
        ProviderKind::Cloudflare,
        "Acme",
        None,
        TOKEN,
        NOW,
    )
    .unwrap();
    assert_eq!(
        added.state,
        ConnectionState::MissingPermission {
            missing: vec!["Pages Read".into(), "Zone Read".into()]
        }
    );
    assert!(added.sentence.contains("Pages Read, Zone Read"));
}

#[test]
fn removing_a_connection_deletes_its_secret_then_its_row() {
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let vault = FakeVault::default();
    let api = FakeCheck::accepting();
    let added = add(
        &env(&db, &vault, &api),
        ProviderKind::Vercel,
        "Team",
        None,
        TOKEN,
        NOW,
    )
    .unwrap();

    *vault.refuse_delete.lock().unwrap() = true;
    let error = remove(&env(&db, &vault, &api), &added.id).unwrap_err();
    assert!(
        error.message.contains("connection stays"),
        "{}",
        error.message
    );
    assert_eq!(stored_rows(&db), 1);
    assert_eq!(vault.entries.lock().unwrap().len(), 1);

    *vault.refuse_delete.lock().unwrap() = false;
    remove(&env(&db, &vault, &api), &added.id).unwrap();
    assert_eq!(stored_rows(&db), 0);
    assert!(vault.entries.lock().unwrap().is_empty());
    // Removing it again is fine.
    remove(&env(&db, &vault, &api), &added.id).unwrap();
}

#[test]
fn a_bad_name_leaves_no_token_behind() {
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let vault = FakeVault::default();
    let api = FakeCheck::accepting();
    let error = add(
        &env(&db, &vault, &api),
        ProviderKind::Vercel,
        "   ",
        None,
        TOKEN,
        NOW,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(vault.entries.lock().unwrap().is_empty());
    for bad in ["", "two words", "line\nbreak"] {
        assert!(check(
            &env(&db, &vault, &api),
            ProviderKind::Vercel,
            None,
            bad,
            NOW
        )
        .is_err());
    }
}

#[test]
fn no_outcome_error_or_debug_output_shows_the_token() {
    let db = Mutex::new(Db::open_in_memory().unwrap());
    let vault = FakeVault::default();
    let api = FakeCheck::accepting();
    let echo = format!("the server echoed {TOKEN}");
    let answers = vec![
        Ok(TokenCheck {
            owner: echo.clone(),
            expires_at_ms: Some(NOW - 1),
            missing: vec![echo.clone()],
        }),
        Err(PError::Invalid(echo.clone())),
        Err(PError::ConnectAgain),
        Err(PError::MissingPermission(echo.clone())),
        Err(PError::NotFound),
        Err(PError::PlanLimit(echo.clone())),
        Err(PError::RateLimited {
            retry_after_secs: 60,
        }),
        Err(PError::Budget {
            retry_after_secs: 5,
        }),
        Err(PError::Rejected(echo.clone())),
        Err(PError::Unavailable { status: 503 }),
        Err(PError::Network(echo.clone())),
        Err(PError::Unexpected {
            status: 418,
            message: echo.clone(),
        }),
    ];
    for answer in answers {
        *api.answer.lock().unwrap() = answer;
        let e = env(&db, &vault, &api);
        let checked = check(&e, ProviderKind::Vercel, None, TOKEN, NOW).unwrap();
        let added = add(&e, ProviderKind::Vercel, "Team", None, TOKEN, NOW);
        let listed = list(&e).unwrap();
        let rechecked: Vec<_> = listed.iter().map(|c| recheck(&e, &c.id, NOW)).collect();
        let text = format!(
            "{checked:?} {} {added:?} {listed:?} {rechecked:?} {}",
            serde_json::to_string(&checked).unwrap(),
            serde_json::to_string(&listed).unwrap(),
        );
        assert!(!text.contains(TOKEN), "{text}");
        if let Err(error) = added {
            assert!(!error.to_string().contains(TOKEN));
        }
    }
    let token = token(TOKEN).unwrap();
    assert!(!format!("{token:?}").contains(TOKEN));
    let rows = db.lock().unwrap().list_connections().unwrap();
    assert!(!format!("{rows:?}").contains(TOKEN));
}

#[tokio::test]
async fn the_app_calls_add_list_and_remove_through_the_fakes() {
    let dir = std::env::temp_dir().join(format!("sv-connections-{}", uuid::Uuid::new_v4()));
    let app = crate::wfrun::tests::app_in(&dir);
    let vault = Arc::new(FakeVault::default());
    let service = &app.monitor.service;
    service.connections.set_vault(vault.clone());
    service.providers.set_api(Arc::new(FakeCheck::accepting()));

    let checked = app
        .monitoring_connection_check(ProviderKind::Vercel, None, TOKEN.into())
        .await
        .unwrap();
    assert!(matches!(checked, CheckOutcome::Accepted { .. }));
    assert!(vault.entries.lock().unwrap().is_empty());

    let added = app
        .monitoring_connection_add(ProviderKind::Vercel, "Team".into(), None, TOKEN.into())
        .await
        .unwrap();
    assert_eq!(app.monitoring_connections().unwrap(), vec![added.clone()]);
    assert_eq!(vault.entries.lock().unwrap().len(), 1);

    app.monitoring_connection_remove(added.id).await.unwrap();
    assert!(app.monitoring_connections().unwrap().is_empty());
    assert!(vault.entries.lock().unwrap().is_empty());
}

#[test]
fn a_token_that_expires_soon_is_said_and_the_table_names_every_provider() {
    let soon = outcome(
        Ok(TokenCheck {
            owner: "me".into(),
            expires_at_ms: Some(NOW + 3 * 86_400_000 + 1),
            missing: Vec::new(),
        }),
        TOKEN,
        NOW,
    );
    let CheckOutcome::Accepted { sentence, .. } = soon else {
        panic!("not accepted");
    };
    assert!(sentence.contains("expires in 3 days"), "{sentence}");
    for provider in ProviderKind::ALL {
        let table = permissions(provider);
        assert_eq!(table.provider, provider);
        assert!(!table.tick.is_empty());
        assert_eq!(ProviderKind::parse(provider.as_str()), Some(provider));
    }
    assert_eq!(
        senvakara_storage::CONNECTION_PROVIDERS,
        ProviderKind::ALL.map(ProviderKind::as_str)
    );
}
