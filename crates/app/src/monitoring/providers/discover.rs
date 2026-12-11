//! What a connection reaches (Vercel projects, Cloudflare Workers, Pages
//! projects and zones, Supabase projects, GitHub repositories), offered as
//! components to add; and adding one, linked to its connection. Like a host
//! scan, discovering only proposes: nothing is added until the user picks.

use senvakara_adapters_providers::https::Token;
use senvakara_core::{CoreError, ErrorCode};
use senvakara_storage::{ComponentRecord, ComponentSave};
use serde::Serialize;

use super::cache::DISCOVER_SECS;
use super::outcome::{from_github, Fetched, Reason, Unavailable};
use super::{call, Ctx, ProviderAuth, Target};
use crate::monitoring::connections::{vault::secret_name, ProviderKind};
use crate::monitoring::views::ComponentPick;
use crate::state::{db_err, CmdResult};

/// The most Cloudflare accounts read in one discovery.
const MAX_ACCOUNTS: usize = 10;

/// A component a connection could add.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiscoverItem {
    /// `provider_deployment`, `managed_database` or `repository`.
    pub kind: String,
    pub locator: String,
    pub name: String,
    /// Where it lives (the account or team), or its state.
    pub note: Option<String>,
}

fn item(target: Target, name: String, note: Option<String>) -> DiscoverItem {
    DiscoverItem {
        kind: target.kind().as_str().to_string(),
        locator: target.to_text(),
        name,
        note,
    }
}

/// The token of connection `id`, for discovery.
fn connection_auth(ctx: &Ctx<'_>, id: &str) -> Fetched<(ProviderKind, ProviderAuth)> {
    let record = ctx
        .env
        .db()
        .get_connection(id)
        .map_err(|e| Unavailable::new(Reason::NotFound, e.to_string()))?;
    let kind = ProviderKind::parse(&record.provider)
        .ok_or_else(|| Unavailable::new(Reason::NotFound, "Unknown provider."))?;
    let gone = || {
        Unavailable::new(
            Reason::ConnectAgain,
            "The provider no longer accepts this connection's token. Connect again.",
        )
    };
    let raw = match ctx.env.vault.get(&secret_name(id)) {
        Ok(Some(raw)) => raw,
        Ok(None) => return Err(gone()),
        Err(error) => return Err(Unavailable::new(Reason::Failed, error.message)),
    };
    let token = Token::new(raw.trim().to_string()).map_err(|_| gone())?;
    Ok((kind, ProviderAuth::new(token, raw, record.scope, id.into())))
}

/// What connection `id` reaches.
pub(crate) fn discover(ctx: &Ctx<'_>, id: &str) -> Fetched<Vec<DiscoverItem>> {
    let key = format!("discover|{id}");
    ctx.cache.get_or(&key, DISCOVER_SECS, ctx.now, || {
        let (kind, auth) = connection_auth(ctx, id)?;
        let api = ctx.env.api;
        let mut items = Vec::new();
        match kind {
            ProviderKind::Vercel => {
                let team = auth.scope.as_deref();
                let projects = call(ctx, &auth, |t| api.vercel_projects(t, team))?;
                for project in projects.items {
                    let note = project.framework.clone();
                    items.push(item(
                        Target::Vercel {
                            project: project.id,
                        },
                        project.name,
                        note,
                    ));
                }
            }
            ProviderKind::Cloudflare => {
                let accounts: Vec<(String, String)> = match auth.scope.clone() {
                    Some(account) => vec![(account.clone(), account)],
                    None => call(ctx, &auth, |t| api.cf_accounts(t))?
                        .items
                        .into_iter()
                        .take(MAX_ACCOUNTS)
                        .map(|a| (a.id, a.name))
                        .collect(),
                };
                for (account, label) in &accounts {
                    let workers = call(ctx, &auth, |t| api.cf_workers(t, account))?;
                    for worker in workers.items {
                        items.push(item(
                            Target::Worker {
                                account: account.clone(),
                                script: worker.name.clone(),
                            },
                            worker.name,
                            Some(format!("Worker in {label}")),
                        ));
                    }
                    let pages = call(ctx, &auth, |t| api.cf_pages_projects(t, account))?;
                    for project in pages.items {
                        items.push(item(
                            Target::Pages {
                                account: account.clone(),
                                project: project.name.clone(),
                            },
                            project.name,
                            Some(format!("Pages project in {label}")),
                        ));
                    }
                }
                let account = auth.scope.as_deref();
                let zones = call(ctx, &auth, |t| api.cf_zones(t, account))?;
                for zone in zones.items {
                    items.push(item(
                        Target::Zone { zone: zone.id },
                        zone.name,
                        Some(format!("Zone, {}", zone.status)),
                    ));
                }
            }
            ProviderKind::Supabase => {
                for project in call(ctx, &auth, |t| api.sb_projects(t))? {
                    items.push(item(
                        Target::Supabase {
                            project: project.reference,
                        },
                        project.name,
                        project.region,
                    ));
                }
            }
        }
        // A name the locator rules refuse is left out, not added broken.
        items.retain(|i| Target::parse(&i.locator).is_some());
        Ok(items)
    })
}

/// The repositories the signed-in GitHub account reaches through the
/// GitHub App's installations.
pub(crate) fn discover_github(ctx: &Ctx<'_>) -> Fetched<Vec<DiscoverItem>> {
    ctx.cache
        .get_or("discover|github", DISCOVER_SECS, ctx.now, || {
            let token = (ctx.github)()?;
            let api = ctx.env.api;
            let installations = api
                .gh_installations(&token)
                .map_err(|e| from_github(e, &token))?;
            let mut items = Vec::new();
            for installation in installations {
                let repos = api
                    .gh_installation_repos(&token, installation.id)
                    .map_err(|e| from_github(e, &token))?;
                for full_name in repos {
                    if let Some(target) = Target::parse(&format!("github:{full_name}")) {
                        items.push(item(target, full_name, Some(installation.account.clone())));
                    }
                }
            }
            Ok(items)
        })
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::InvalidInput, message)
}

/// Adds `pick` to `app_id` as a provider component linked to connection
/// `connection` (none for a repository). Returns the stored component; one
/// already in the app is returned as stored and linked again.
pub(crate) fn add(
    ctx: &Ctx<'_>,
    app_id: &str,
    connection: Option<&str>,
    pick: &ComponentPick,
) -> CmdResult<ComponentRecord> {
    let target = Target::parse(&pick.locator)
        .ok_or_else(|| invalid(format!("{} does not name a provider project", pick.locator)))?;
    if target.kind().as_str() != pick.kind {
        return Err(invalid(format!("{} is not a {}", pick.locator, pick.kind)));
    }
    let connection = match (target.provider(), connection) {
        (None, _) => None,
        (Some(kind), Some(id)) => {
            let record = ctx
                .env
                .db()
                .get_connection(id)
                .map_err(|e| db_err("monitoring", e))?;
            if record.provider != kind.as_str() {
                return Err(invalid(format!(
                    "{} needs a {} connection",
                    pick.locator,
                    kind.label()
                )));
            }
            Some(id.to_string())
        }
        (Some(kind), None) => {
            return Err(invalid(format!(
                "Pick the {} connection for this component.",
                kind.label()
            )))
        }
    };
    let save = ComponentSave {
        app_id: app_id.into(),
        name: pick.name.trim().to_string(),
        kind: pick.kind.clone(),
        host_id: None,
        locator: target.to_text(),
        sources: vec!["provider".into()],
    };
    let mut db = ctx.env.db();
    let added = db
        .add_components(std::slice::from_ref(&save))
        .map_err(|e| db_err("monitoring", e))?;
    let component = added
        .into_iter()
        .next()
        .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "the component was not added"))?;
    if let Some(id) = connection {
        db.link_component(&component.id, &id)
            .map_err(|e| db_err("monitoring", e))?;
    }
    crate::monitoring::alerts::seed_quietly(&mut db, std::slice::from_ref(&component));
    Ok(component)
}

/// Links a provider component to a connection of its provider.
pub(crate) fn link(ctx: &Ctx<'_>, component_id: &str, connection: &str) -> CmdResult<()> {
    let db = ctx.env.db();
    let component = db
        .get_component(component_id)
        .map_err(|e| db_err("monitoring", e))?;
    let record = db
        .get_connection(connection)
        .map_err(|e| db_err("monitoring", e))?;
    let wanted = Target::parse(&component.locator).and_then(|t| t.provider());
    if wanted.map(ProviderKind::as_str) != Some(record.provider.as_str()) {
        return Err(invalid(format!(
            "{} cannot use a {} connection",
            component.name, record.provider
        )));
    }
    db.link_component(component_id, connection)
        .map_err(|e| db_err("monitoring", e))
}
