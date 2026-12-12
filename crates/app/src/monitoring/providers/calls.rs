//! The provider entry points on [`App`]. Data calls return
//! `CmdResult<Fetched<T>>`: the outer error is the app's own (an unknown
//! component), the inner one is why the provider's data is not available.

use std::sync::Arc;

use senvakara_storage::ComponentRecord;

use super::data::{
    analytics, deployments, domains, health, security, DeployItem, DomainView, HealthView,
    SecurityAlertsView, TrafficView,
};
use super::deploys::{deploys, DeploysView};
use super::discover::{self, DiscoverItem};
use super::logs::{build_log, logs, LogEntry, LogQuery, LogsView};
use super::{with_ctx, Ctx, Fetched};
use crate::monitoring::views::ComponentPick;
use crate::state::{db_err, CmdResult};
use crate::App;

fn component(ctx: &Ctx<'_>, id: &str) -> CmdResult<ComponentRecord> {
    ctx.env
        .db()
        .get_component(id)
        .map_err(|e| db_err("monitoring", e))
}

impl App {
    /// Runs `work` on the blocking pool with the provider context and the
    /// component `id`.
    async fn with_component<T: Send + 'static>(
        self: &Arc<Self>,
        id: String,
        work: impl FnOnce(&Ctx<'_>, &ComponentRecord) -> T + Send + 'static,
    ) -> CmdResult<T> {
        let app = self.clone();
        self.blocking(move || {
            with_ctx(&app, |ctx| {
                let record = component(ctx, &id)?;
                Ok(work(ctx, &record))
            })
        })
        .await
    }

    /// What connection `connection_id` reaches, as components to add.
    pub async fn monitoring_provider_discover(
        self: &Arc<Self>,
        connection_id: String,
    ) -> CmdResult<Fetched<Vec<DiscoverItem>>> {
        let app = self.clone();
        self.blocking(move || {
            Ok(with_ctx(&app, |ctx| {
                discover::discover(ctx, &connection_id)
            }))
        })
        .await
    }

    /// The repositories the signed-in GitHub account reaches.
    pub async fn monitoring_github_discover(
        self: &Arc<Self>,
    ) -> CmdResult<Fetched<Vec<DiscoverItem>>> {
        let app = self.clone();
        self.blocking(move || Ok(with_ctx(&app, discover::discover_github)))
            .await
    }

    /// Adds a discovered provider component to `app_id`, linked to
    /// `connection_id` (none for a repository: it uses the GitHub account).
    pub fn monitoring_add_provider_component(
        &self,
        app_id: String,
        connection_id: Option<String>,
        pick: ComponentPick,
    ) -> CmdResult<ComponentRecord> {
        with_ctx(self, |ctx| {
            discover::add(ctx, &app_id, connection_id.as_deref(), &pick)
        })
    }

    /// Links a provider component to another connection of its provider.
    pub fn monitoring_link_connection(
        &self,
        component_id: String,
        connection_id: String,
    ) -> CmdResult<()> {
        self.monitor.service.providers.cache.clear();
        with_ctx(self, |ctx| {
            discover::link(ctx, &component_id, &connection_id)
        })
    }

    /// Deployments of a provider component, or the newest run of a
    /// repository, newest first.
    pub async fn monitoring_deployments(
        self: &Arc<Self>,
        component_id: String,
    ) -> CmdResult<Fetched<Vec<DeployItem>>> {
        self.with_component(component_id, deployments).await
    }

    /// The Deploys tab of an app: GitHub Actions, Vercel and Cloudflare
    /// together, newest first.
    pub async fn monitoring_deploys(self: &Arc<Self>, app_id: String) -> CmdResult<DeploysView> {
        let app = self.clone();
        self.blocking(move || {
            with_ctx(&app, |ctx| {
                let components = ctx
                    .env
                    .db()
                    .list_components(&app_id)
                    .map_err(|e| db_err("monitoring", e))?;
                Ok(deploys(ctx, &components))
            })
        })
        .await
    }

    /// Provider log lines of a component, with the provider's retention.
    pub async fn monitoring_provider_logs(
        self: &Arc<Self>,
        component_id: String,
        query: LogQuery,
    ) -> CmdResult<Fetched<LogsView>> {
        self.with_component(component_id, move |ctx, c| logs(ctx, c, &query))
            .await
    }

    /// The build log of one Vercel deployment.
    pub async fn monitoring_build_log(
        self: &Arc<Self>,
        component_id: String,
        deployment_id: String,
    ) -> CmdResult<Fetched<Vec<LogEntry>>> {
        self.with_component(component_id, move |ctx, c| {
            build_log(ctx, c, &deployment_id)
        })
        .await
    }

    /// Health per service of a managed database.
    pub async fn monitoring_provider_health(
        self: &Arc<Self>,
        component_id: String,
    ) -> CmdResult<Fetched<HealthView>> {
        self.with_component(component_id, health).await
    }

    /// Request counts of a Worker, a zone or a database in a window.
    pub async fn monitoring_provider_traffic(
        self: &Arc<Self>,
        component_id: String,
        query: LogQuery,
    ) -> CmdResult<Fetched<TrafficView>> {
        self.with_component(component_id, move |ctx, c| analytics(ctx, c, &query))
            .await
    }

    /// The domains of a Vercel project.
    pub async fn monitoring_provider_domains(
        self: &Arc<Self>,
        component_id: String,
    ) -> CmdResult<Fetched<Vec<DomainView>>> {
        self.with_component(component_id, domains).await
    }

    /// Open Dependabot, code scanning and secret scanning alerts of a
    /// repository.
    pub async fn monitoring_security_alerts(
        self: &Arc<Self>,
        component_id: String,
    ) -> CmdResult<Fetched<SecurityAlertsView>> {
        self.with_component(component_id, security).await
    }
}
