//! Provider data against a fake [`ProviderApi`], a fake credential store
//! and a real database: deployments and the Deploys tab, logs with their
//! retention and window limits, health, GitHub alerts passed through, the
//! cache, and every refusal as a typed "not available" without the token.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use senvakara_adapters_github::{
    Alerts, Commit, DependabotAlert, Error as GhError, RepoName, Run, RunState,
};
use senvakara_adapters_providers::https::Token;
use senvakara_adapters_providers::supabase::{Health, LogSource, Service, ServiceHealth};
use senvakara_adapters_providers::{
    DeployState, Deployment, Error as PError, Listed, LogLine, TokenCheck, Window,
};
use senvakara_storage::{ComponentRecord, ComponentSave, ConnectionSave, Db};
use zeroize::Zeroizing;

use super::cache::Cache;
use super::data::{deployments, health, security, AlertList};
use super::logs::{logs, LogQuery};
use super::*;
use crate::monitoring::connections::tests::{FakeVault, TOKEN};
use crate::monitoring::connections::{vault::Vault, Env};

mod flows;

const NOW_MS: i64 = 1_800_000_000_000;
const HOUR: i64 = 3_600_000;

pub(crate) type Answer<T> = Mutex<Option<Result<T, PError>>>;

/// Answers what each field holds and counts the calls.
#[derive(Default)]
pub(crate) struct Fake {
    calls: Mutex<Vec<String>>,
    pub vercel: Answer<Listed<Deployment>>,
    worker: Answer<Listed<Deployment>>,
    pub health: Answer<Vec<ServiceHealth>>,
    windows: Mutex<Vec<(i64, i64)>>,
    dependabot: Mutex<Option<Alerts<DependabotAlert>>>,
}

fn answer<T: Clone>(slot: &Answer<T>) -> Result<T, PError> {
    slot.lock()
        .unwrap()
        .clone()
        .unwrap_or(Err(PError::NotFound))
}

impl Fake {
    fn note(&self, call: &str) {
        self.calls.lock().unwrap().push(call.into());
    }

    fn count(&self, call: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| *c == call)
            .count()
    }
}

impl ProviderApi for Fake {
    fn check(&self, _: ProviderKind, _: &Token, _: Option<&str>) -> Result<TokenCheck, PError> {
        Err(PError::NotFound)
    }
    fn vercel_deployments(
        &self,
        _: &Token,
        _: Option<&str>,
        _: &str,
        _: usize,
    ) -> Result<Listed<Deployment>, PError> {
        self.note("vercel");
        answer(&self.vercel)
    }
    fn cf_worker_deployments(
        &self,
        _: &Token,
        _: &str,
        _: &str,
    ) -> Result<Listed<Deployment>, PError> {
        self.note("worker");
        answer(&self.worker)
    }
    fn sb_health(&self, _: &Token, _: &str, _: &[Service]) -> Result<Vec<ServiceHealth>, PError> {
        self.note("health");
        answer(&self.health)
    }
    fn sb_logs(
        &self,
        _: &Token,
        _: &str,
        _: LogSource,
        window: Window,
        _: usize,
    ) -> Result<Listed<LogLine>, PError> {
        self.windows
            .lock()
            .unwrap()
            .push((window.from_ms(), window.to_ms()));
        Ok(Listed {
            items: Vec::new(),
            more: false,
        })
    }
    fn gh_default_branch(&self, _: &str, _: &RepoName) -> Result<String, GhError> {
        Ok("main".into())
    }
    fn gh_latest_run(&self, _: &str, _: &RepoName, _: &str) -> Result<Option<Run>, GhError> {
        Ok(Some(Run {
            name: "CI".into(),
            state: RunState::Failed("failure".into()),
            url: "https://github.com/acme/shop/actions/runs/7".into(),
        }))
    }
    fn gh_head(&self, _: &str, _: &RepoName, _: &str) -> Result<Commit, GhError> {
        Ok(Commit {
            sha: "abc1234".into(),
            message: "Fix the cart\n\nlong body".into(),
            date: Some("2027-01-15T08:00:00Z".into()),
        })
    }
    fn gh_dependabot(&self, _: &str, _: &RepoName) -> Result<Alerts<DependabotAlert>, GhError> {
        Ok(self
            .dependabot
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(Alerts::NotEnabled))
    }
    fn gh_code_scanning(
        &self,
        _: &str,
        _: &RepoName,
    ) -> Result<Alerts<senvakara_adapters_github::CodeScanningAlert>, GhError> {
        Ok(Alerts::NeedsAddOn)
    }
    fn gh_secret_scanning(
        &self,
        _: &str,
        _: &RepoName,
    ) -> Result<Alerts<senvakara_adapters_github::SecretScanningAlert>, GhError> {
        Err(GhError::Forbidden("Secret scanning alerts".into()))
    }
}

pub(crate) fn deployment(id: &str, state: DeployState, at: i64) -> Deployment {
    Deployment {
        id: id.into(),
        state,
        environment: Some("production".into()),
        url: Some(format!("https://{id}.example.app")),
        created_ms: Some(at),
        branch: Some("main".into()),
        commit: Some(format!("{id}-sha")),
        message: Some("Deploy".into()),
    }
}

struct World {
    db: Mutex<Db>,
    vault: FakeVault,
    api: Fake,
    cache: Cache,
    app_id: String,
}

impl World {
    fn new() -> World {
        let db = Db::open_in_memory().unwrap();
        let app_id = db.create_app("Shop").unwrap().id;
        World {
            db: Mutex::new(db),
            vault: FakeVault::default(),
            api: Fake::default(),
            cache: Cache::default(),
            app_id,
        }
    }

    /// A connection of `provider` with the test token in the store.
    fn connection(&self, provider: &str) -> String {
        let id = senvakara_storage::new_connection_id();
        self.db
            .lock()
            .unwrap()
            .add_connection(&ConnectionSave {
                id: id.clone(),
                provider: provider.into(),
                name: provider.into(),
                scope: None,
                outcome: "ok".into(),
                note: None,
            })
            .unwrap();
        self.vault
            .put(&connections::vault::secret_name(&id), TOKEN)
            .unwrap();
        id
    }

    fn component(&self, kind: &str, locator: &str, connection: Option<&str>) -> ComponentRecord {
        let mut db = self.db.lock().unwrap();
        let record = db
            .add_components(&[ComponentSave {
                app_id: self.app_id.clone(),
                name: locator.into(),
                kind: kind.into(),
                host_id: None,
                locator: locator.into(),
                sources: vec!["provider".into()],
            }])
            .unwrap()
            .remove(0);
        if let Some(id) = connection {
            db.link_component(&record.id, id).unwrap();
        }
        record
    }

    /// Runs `work` with the clock `later` past the start.
    fn at<T>(&self, later: Duration, work: impl FnOnce(&Ctx<'_>) -> T) -> T {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let start = *START.get_or_init(Instant::now);
        let env = Env {
            db: &self.db,
            vault: &self.vault,
            api: &self.api,
        };
        let github = || Ok(Zeroizing::new("gho_test".to_string()));
        work(&Ctx {
            env: &env,
            github: &github,
            cache: &self.cache,
            now: start + later,
            now_ms: NOW_MS + later.as_millis() as i64,
        })
    }
}

const ZERO: Duration = Duration::ZERO;

#[test]
fn deployments_come_newest_first_and_are_kept_for_a_minute() {
    let world = World::new();
    let conn = world.connection("vercel");
    let site = world.component("provider_deployment", "vercel:prj_1", Some(&conn));
    *world.api.vercel.lock().unwrap() = Some(Ok(Listed {
        items: vec![
            deployment("old", DeployState::Ready, NOW_MS - 2 * HOUR),
            deployment("new", DeployState::Failed, NOW_MS - HOUR),
        ],
        more: false,
    }));
    let items = world.at(ZERO, |ctx| deployments(ctx, &site)).unwrap();
    assert_eq!(items[0].id, "new");
    assert_eq!(items[0].state, "failed");
    assert_eq!(items[0].sha.as_deref(), Some("new-sha"));
    world
        .at(Duration::from_secs(59), |ctx| deployments(ctx, &site))
        .unwrap();
    assert_eq!(world.api.count("vercel"), 1);
    world
        .at(Duration::from_secs(61), |ctx| deployments(ctx, &site))
        .unwrap();
    assert_eq!(world.api.count("vercel"), 2);
}

#[test]
fn every_refusal_is_a_typed_gap_without_the_token() {
    let echo = format!("echo {TOKEN}");
    let cases = [
        (PError::PlanLimit(echo.clone()), Reason::PlanLimit),
        (
            PError::MissingPermission(echo.clone()),
            Reason::MissingPermission,
        ),
        (
            PError::RateLimited {
                retry_after_secs: 20,
            },
            Reason::RateLimited {
                retry_after_secs: 20,
            },
        ),
        (
            PError::Budget {
                retry_after_secs: 5,
            },
            Reason::Budget {
                retry_after_secs: 5,
            },
        ),
        (PError::Rejected(echo.clone()), Reason::Failed),
        (PError::Network(echo), Reason::Failed),
    ];
    for (error, reason) in cases {
        let world = World::new();
        let conn = world.connection("vercel");
        let site = world.component("provider_deployment", "vercel:prj_1", Some(&conn));
        *world.api.vercel.lock().unwrap() = Some(Err(error));
        let gap = world.at(ZERO, |ctx| deployments(ctx, &site)).unwrap_err();
        assert_eq!(gap.reason, reason);
        assert!(!gap.sentence.contains(TOKEN), "{}", gap.sentence);
        assert!(!format!("{gap:?}").contains(TOKEN));
    }
}

#[test]
fn a_rate_limit_is_kept_only_for_its_wait() {
    let world = World::new();
    let conn = world.connection("cloudflare");
    let worker = world.component(
        "provider_deployment",
        "cloudflare-worker:acc/api",
        Some(&conn),
    );
    *world.api.worker.lock().unwrap() = Some(Err(PError::RateLimited {
        retry_after_secs: 10,
    }));
    for secs in [0, 5, 9] {
        let gap = world
            .at(Duration::from_secs(secs), |ctx| deployments(ctx, &worker))
            .unwrap_err();
        assert!(matches!(gap.reason, Reason::RateLimited { .. }));
    }
    assert_eq!(world.api.count("worker"), 1);
    *world.api.worker.lock().unwrap() = Some(Ok(Listed {
        items: vec![deployment("w1", DeployState::Ready, NOW_MS)],
        more: false,
    }));
    let items = world
        .at(Duration::from_secs(11), |ctx| deployments(ctx, &worker))
        .unwrap();
    assert_eq!(items[0].provider, "cloudflare");
}

#[test]
fn a_refused_token_marks_the_connection_and_stops_calling() {
    let world = World::new();
    let conn = world.connection("vercel");
    let site = world.component("provider_deployment", "vercel:prj_1", Some(&conn));
    *world.api.vercel.lock().unwrap() = Some(Err(PError::ConnectAgain));
    let gap = world.at(ZERO, |ctx| deployments(ctx, &site)).unwrap_err();
    assert_eq!(gap.reason, Reason::ConnectAgain);
    let stored = world.db.lock().unwrap().get_connection(&conn).unwrap();
    assert_eq!(stored.outcome.as_deref(), Some("connect_again"));
    // "Connect again" is never cached, but the marked connection is not
    // called again until it is connected again.
    let gap = world.at(ZERO, |ctx| deployments(ctx, &site)).unwrap_err();
    assert_eq!(gap.reason, Reason::ConnectAgain);
    assert_eq!(world.api.count("vercel"), 1);
}

#[test]
fn no_link_or_no_such_data_is_said_as_such() {
    let world = World::new();
    let alone = world.component("provider_deployment", "vercel:prj_2", None);
    let gap = world.at(ZERO, |ctx| deployments(ctx, &alone)).unwrap_err();
    assert_eq!(gap.reason, Reason::NotConnected);
    let conn = world.connection("supabase");
    let db = world.component("managed_database", "supabase:abcdefgh", Some(&conn));
    let gap = world.at(ZERO, |ctx| deployments(ctx, &db)).unwrap_err();
    assert_eq!(gap.reason, Reason::NotOffered);
    assert!(world.api.calls.lock().unwrap().is_empty());
}

#[test]
fn supabase_logs_ask_at_most_24_hours_and_state_the_retention() {
    let world = World::new();
    let conn = world.connection("supabase");
    let db = world.component("managed_database", "supabase:abcdefgh", Some(&conn));
    let query = LogQuery {
        from_ms: NOW_MS - 3 * 24 * HOUR,
        to_ms: NOW_MS,
        source: Some("postgres".into()),
    };
    let view = world.at(ZERO, |ctx| logs(ctx, &db, &query)).unwrap();
    assert_eq!(
        *world.api.windows.lock().unwrap(),
        vec![(NOW_MS - 24 * HOUR, NOW_MS)]
    );
    assert!(view.note.is_some());
    assert!(view.retention.contains("1 day on Free"));
    let bad = LogQuery {
        source: Some("disk".into()),
        ..query
    };
    assert!(world.at(ZERO, |ctx| logs(ctx, &db, &bad)).is_err());
}

#[test]
fn one_unhealthy_service_makes_the_database_unhealthy() {
    let world = World::new();
    let conn = world.connection("supabase");
    let db = world.component("managed_database", "supabase:abcdefgh", Some(&conn));
    *world.api.health.lock().unwrap() = Some(Ok(vec![
        ServiceHealth {
            service: "db".into(),
            health: Health::Healthy,
            error: None,
        },
        ServiceHealth {
            service: "auth".into(),
            health: Health::Unhealthy,
            error: Some("down".into()),
        },
    ]));
    let view = world.at(ZERO, |ctx| health(ctx, &db)).unwrap();
    assert_eq!(view.overall, "unhealthy");
    assert_eq!(view.services.len(), 2);
}

#[test]
fn github_alert_outcomes_are_passed_through() {
    let world = World::new();
    let repo = world.component("repository", "github:acme/shop", None);
    *world.api.dependabot.lock().unwrap() = Some(Alerts::Listed {
        items: vec![DependabotAlert {
            number: 3,
            state: "open".into(),
            ecosystem: "npm".into(),
            package: "left-pad".into(),
            manifest: None,
            ghsa_id: None,
            cve_id: None,
            summary: "Prototype pollution".into(),
            severity: "critical".into(),
            patched_version: Some("1.3.1".into()),
            url: "https://github.com/acme/shop/security/dependabot/3".into(),
            created_at: None,
        }],
        more: false,
    });
    let view = world.at(ZERO, |ctx| security(ctx, &repo)).unwrap();
    let AlertList::Listed { items, .. } = &view.dependabot else {
        panic!("not listed");
    };
    assert_eq!(items[0].severity.as_deref(), Some("critical"));
    assert_eq!(view.code_scanning, AlertList::NeedsAddOn);
    let AlertList::Unavailable { gap } = &view.secret_scanning else {
        panic!("not unavailable");
    };
    assert_eq!(gap.reason, Reason::MissingPermission);
}
