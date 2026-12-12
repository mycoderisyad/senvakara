//! The Deploys tab, discovery and adding, locators, and the App calls.

use super::*;
use crate::monitoring::providers::deploys::{deploys, iso_ms};
use crate::monitoring::providers::discover::{add, discover};
use crate::monitoring::views::ComponentPick;
#[test]
fn the_deploys_tab_merges_providers_by_time_and_lists_gaps_apart() {
    let world = World::new();
    let vercel = world.connection("vercel");
    let cloudflare = world.connection("cloudflare");
    world.component("provider_deployment", "vercel:prj_1", Some(&vercel));
    world.component(
        "provider_deployment",
        "cloudflare-worker:acc/api",
        Some(&cloudflare),
    );
    world.component("repository", "github:acme/shop", None);
    world.component("provider_deployment", "cloudflare-pages:acc/docs", None);
    world.component(
        "provider_deployment",
        "cloudflare-zone:zone1",
        Some(&cloudflare),
    );
    let run_at = iso_ms("2027-01-15T08:00:00Z").unwrap();
    *world.api.vercel.lock().unwrap() = Some(Ok(Listed {
        items: vec![deployment("v1", DeployState::Ready, run_at - HOUR)],
        more: false,
    }));
    *world.api.worker.lock().unwrap() = Some(Ok(Listed {
        items: vec![deployment("w1", DeployState::Ready, run_at + HOUR)],
        more: false,
    }));
    let components = world
        .db
        .lock()
        .unwrap()
        .list_components(&world.app_id)
        .unwrap();
    let view = world.at(ZERO, |ctx| deploys(ctx, &components));
    let order: Vec<(&str, &str)> = view
        .entries
        .iter()
        .map(|e| (e.item.provider.as_str(), e.item.state.as_str()))
        .collect();
    assert_eq!(
        order,
        [
            ("cloudflare", "ready"),
            ("github", "failure"),
            ("vercel", "ready")
        ]
    );
    let github = &view.entries[1].item;
    assert_eq!(github.sha.as_deref(), Some("abc1234"));
    assert_eq!(github.message.as_deref(), Some("Fix the cart"));
    assert_eq!(view.gaps.len(), 1);
    assert_eq!(view.gaps[0].unavailable.reason, Reason::NotConnected);
}

#[test]
fn a_discovered_project_is_added_once_and_linked_to_its_connection() {
    let world = World::new();
    let conn = world.connection("vercel");
    let supabase = world.connection("supabase");
    let pick = ComponentPick {
        kind: "provider_deployment".into(),
        name: "Shop site".into(),
        locator: "vercel:prj_9".into(),
    };
    let added = world
        .at(ZERO, |ctx| add(ctx, &world.app_id, Some(&conn), &pick))
        .unwrap();
    let again = world
        .at(ZERO, |ctx| add(ctx, &world.app_id, Some(&conn), &pick))
        .unwrap();
    assert_eq!(added.id, again.id);
    assert_eq!(added.sources, ["provider"]);
    let linked = world.db.lock().unwrap().component_connection(&added.id);
    assert_eq!(linked.unwrap(), Some(conn.clone()));
    for (connection, locator) in [
        (Some(supabase.as_str()), "vercel:prj_9"),
        (None, "vercel:prj_9"),
        (Some(conn.as_str()), "vercel:bad name"),
    ] {
        let pick = ComponentPick {
            locator: locator.into(),
            ..pick.clone()
        };
        assert!(world
            .at(ZERO, |ctx| add(ctx, &world.app_id, connection, &pick))
            .is_err());
    }
    // A connection the provider has no projects for: "not found" from the
    // fake, as a typed gap.
    let gap = world.at(ZERO, |ctx| discover(ctx, &conn)).unwrap_err();
    assert_eq!(gap.reason, Reason::NotFound);
}

#[test]
fn locators_round_trip_and_times_parse() {
    for text in [
        "vercel:prj_1",
        "cloudflare-worker:acc/api",
        "cloudflare-pages:acc/docs",
        "cloudflare-zone:zone1",
        "supabase:abcdefgh",
        "github:acme/shop",
    ] {
        assert_eq!(Target::parse(text).unwrap().to_text(), text);
    }
    for bad in [
        "vercel:",
        "cloudflare-worker:acc",
        "ftp:x",
        "vercel:a b",
        "github:/x",
    ] {
        assert!(Target::parse(bad).is_none(), "{bad}");
    }
    assert_eq!(iso_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(iso_ms("2000-03-01T00:00:01Z"), Some(951_868_801_000));
    assert_eq!(iso_ms("2000-03-01"), None);
}

#[tokio::test]
async fn the_app_adds_a_repository_and_reads_its_deploys_through_the_fakes() {
    let dir = std::env::temp_dir().join(format!("sv-providers-{}", uuid::Uuid::new_v4()));
    let app = crate::wfrun::tests::app_in(&dir);
    let service = &app.monitor.service;
    service
        .connections
        .set_vault(std::sync::Arc::new(FakeVault::default()));
    service
        .providers
        .set_api(std::sync::Arc::new(Fake::default()));
    service.providers.set_github_token("gho_test");
    let shop = app.monitoring_add_app("Shop".into()).unwrap();
    let repo = app
        .monitoring_add_provider_component(
            shop.id.clone(),
            None,
            ComponentPick {
                kind: "repository".into(),
                name: "acme/shop".into(),
                locator: "github:acme/shop".into(),
            },
        )
        .unwrap();
    let view = app.monitoring_deploys(shop.id).await.unwrap();
    assert_eq!(view.entries.len(), 1);
    assert_eq!(view.entries[0].component_id, repo.id);
    let alerts = app
        .monitoring_security_alerts(repo.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(alerts.dependabot, AlertList::NotEnabled);
}
