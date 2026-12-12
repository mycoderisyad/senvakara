//! Provider data of the Monitoring section (MON-IMPL-24..27, ADR-046):
//! deployments, logs, health, request counts and security alerts of
//! components on Vercel, Cloudflare, Supabase and GitHub.
//!
//! - Calls go through [`ProviderApi`], one client per provider for the
//!   app's lifetime, so the adapters' request budgets hold; only the PC
//!   calls a provider, and no provider token is ever sent to a host.
//! - A component's token comes from its linked connection (Credential
//!   Manager); a repository uses the signed-in GitHub account.
//! - Answers are kept in memory for a stated time ([`cache`]).
//! - Data that cannot be shown is a typed [`Unavailable`] with a sentence:
//!   not connected, connect again, a missing permission, the plan, a rate
//!   limit or this app's own budget.
//!
//! Blocking: every call runs on the blocking pool.

mod api;
pub(crate) mod cache;
mod calls;
mod data;
mod deploys;
mod discover;
mod logs;
mod outcome;
pub(crate) mod signals;
mod target;

#[cfg(test)]
pub(crate) mod tests;

pub(crate) use api::{Live, ProviderApi};
pub use data::{
    AlertList, DeployItem, DomainView, HealthView, SecurityAlert, SecurityAlertsView,
    ServiceHealthView, TrafficPointView, TrafficView,
};
pub use deploys::{DeployEntry, DeployGap, DeploysView};
pub use discover::DiscoverItem;
pub use logs::{LogEntry, LogQuery, LogsView};
pub use outcome::{Fetched, Reason, Unavailable};
pub(crate) use target::Target;

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use senvakara_adapters_providers::https::Token;
use senvakara_adapters_providers::Error as PError;
use senvakara_storage::ComponentRecord;
use zeroize::Zeroizing;

use super::connections::{self, vault::secret_name, ProviderKind};
use crate::App;
use cache::Cache;
use outcome::from_provider;

/// The section's provider state inside `monitoring::Service`.
#[derive(Default)]
pub(crate) struct State {
    api: OnceLock<Arc<dyn ProviderApi>>,
    pub(crate) cache: Cache,
    /// A GitHub token for the tests in place of the signed-in account.
    #[cfg(test)]
    github: OnceLock<String>,
}

impl State {
    /// The provider calls: the adapters, made on first use.
    pub(crate) fn api(&self) -> Arc<dyn ProviderApi> {
        self.api.get_or_init(|| Arc::new(Live::new())).clone()
    }

    /// Puts a fake in place of the adapters; only before the first use.
    #[cfg(test)]
    pub(crate) fn set_api(&self, api: Arc<dyn ProviderApi>) {
        let _ = self.api.set(api);
    }

    #[cfg(test)]
    pub(crate) fn set_github_token(&self, token: &str) {
        let _ = self.github.set(token.to_string());
    }
}

/// A source of the GitHub account's token.
pub(crate) type GithubSource<'a> = &'a dyn Fn() -> Fetched<Zeroizing<String>>;

/// What the provider functions touch, so the tests can swap each part.
pub(crate) struct Ctx<'a> {
    pub env: &'a connections::Env<'a>,
    pub github: GithubSource<'a>,
    pub cache: &'a Cache,
    pub now: Instant,
    pub now_ms: i64,
}

/// Runs `work` with the app's connections, GitHub account and cache.
pub(crate) fn with_ctx<T>(app: &App, work: impl FnOnce(&Ctx<'_>) -> T) -> T {
    let state = &app.monitor.service.providers;
    let github = || -> Fetched<Zeroizing<String>> {
        #[cfg(test)]
        if let Some(fake) = state.github.get() {
            return Ok(Zeroizing::new(fake.clone()));
        }
        crate::github::token_for(app, None)
            .map(|token| Zeroizing::new(token.as_str().to_string()))
            .map_err(|error| Unavailable::new(Reason::NotConnected, error.message))
    };
    connections::with_env(app, |env| {
        work(&Ctx {
            env,
            github: &github,
            cache: &state.cache,
            now: Instant::now(),
            now_ms: connections::now_ms(),
        })
    })
}

/// The token of a provider component's linked connection, read right
/// before the call.
pub(crate) struct ProviderAuth {
    pub token: Token,
    /// The same text, only to blank it out of sentences.
    raw: Zeroizing<String>,
    pub scope: Option<String>,
    connection: String,
}

impl ProviderAuth {
    pub(crate) fn new(
        token: Token,
        raw: Zeroizing<String>,
        scope: Option<String>,
        connection: String,
    ) -> ProviderAuth {
        ProviderAuth {
            token,
            raw,
            scope,
            connection,
        }
    }
}

const CONNECT_AGAIN: &str = "The provider no longer accepts this connection's token. \
     Connect again in Connections.";

/// The token for `component`, of provider `kind`, or why there is none.
/// A connection already marked "connect again" is not called until it is
/// connected again, so a dead token is not tried on every poll.
pub(crate) fn provider_auth(
    ctx: &Ctx<'_>,
    component: &ComponentRecord,
    kind: ProviderKind,
) -> Fetched<ProviderAuth> {
    let failed = |error: senvakara_storage::StorageError| {
        Unavailable::new(
            Reason::Failed,
            format!("The connection could not be read: {error}"),
        )
    };
    let linked = ctx.env.db().component_connection(&component.id);
    let Some(id) = linked.map_err(failed)? else {
        return Err(Unavailable::new(
            Reason::NotConnected,
            format!(
                "No {} connection is linked to this component. Link one in Connections.",
                kind.label()
            ),
        ));
    };
    let record = ctx.env.db().get_connection(&id).map_err(failed)?;
    if record.provider != kind.as_str() {
        return Err(Unavailable::new(
            Reason::NotConnected,
            format!(
                "The linked connection is not a {} connection. Link one in Connections.",
                kind.label()
            ),
        ));
    }
    if record.outcome.as_deref() == Some("connect_again") {
        return Err(Unavailable::new(Reason::ConnectAgain, CONNECT_AGAIN));
    }
    let gone = || Unavailable::new(Reason::ConnectAgain, CONNECT_AGAIN);
    let raw = match ctx.env.vault.get(&secret_name(&id)) {
        Ok(Some(raw)) => raw,
        Ok(None) => return Err(gone()),
        Err(error) => return Err(Unavailable::new(Reason::Failed, error.message)),
    };
    let token = Token::new(raw.trim().to_string()).map_err(|_| gone())?;
    Ok(ProviderAuth::new(token, raw, record.scope, id))
}

/// Runs one provider call; a refused token marks the connection "connect
/// again".
pub(crate) fn call<T>(
    ctx: &Ctx<'_>,
    auth: &ProviderAuth,
    work: impl FnOnce(&Token) -> Result<T, PError>,
) -> Fetched<T> {
    work(&auth.token).map_err(|error| {
        let gap = from_provider(error, &auth.raw);
        if gap.reason == Reason::ConnectAgain {
            connections::mark_connect_again(ctx.env, &auth.connection);
        }
        gap
    })
}
