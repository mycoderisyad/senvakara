//! The provider calls the monitoring service makes, behind one trait so the
//! service is tested with a fake (the adapters' own fake transport is for
//! their tests only). [`Live`] is the real one: the adapters of
//! `senvakara-adapters-providers`, one client per provider for the app's
//! lifetime so their request budgets and rate-limit memory hold, and the
//! app's one GitHub client.
//!
//! Every method but `check` has a default that answers "not found", so a
//! fake overrides only what its test needs; [`Live`] overrides them all.
//! Blocking: every method runs on the blocking pool.

use senvakara_adapters_github::{
    Alerts, CodeScanningAlert, Commit, DependabotAlert, Error as GhError, Installation, RepoName,
    Run, SecretScanningAlert,
};
use senvakara_adapters_providers::cloudflare::{
    Account, Cloudflare, FirewallEvent, PagesProject, TrafficPoint, Worker, WorkerPoint, Zone,
};
use senvakara_adapters_providers::https::Token;
use senvakara_adapters_providers::supabase::{
    self, Interval, LogSource, RequestCount, Service, ServiceHealth, Supabase,
};
use senvakara_adapters_providers::vercel::{self, Domain, Vercel};
use senvakara_adapters_providers::{
    Deployment, Error as PError, Listed, LogLine, TokenCheck, Window,
};

use crate::monitoring::connections::ProviderKind;

type P<T> = Result<T, PError>;
type G<T> = Result<T, GhError>;

/// What the service asks of the providers.
#[allow(unused_variables)]
pub(crate) trait ProviderApi: Send + Sync {
    /// Checks a token before it is saved: owner, expiry, permissions the
    /// app needs that were refused.
    fn check(&self, kind: ProviderKind, token: &Token, scope: Option<&str>) -> P<TokenCheck>;

    fn vercel_projects(&self, token: &Token, team: Option<&str>) -> P<Listed<vercel::Project>> {
        Err(PError::NotFound)
    }
    fn vercel_deployments(
        &self,
        token: &Token,
        team: Option<&str>,
        project: &str,
        max: usize,
    ) -> P<Listed<Deployment>> {
        Err(PError::NotFound)
    }
    fn vercel_build_log(
        &self,
        token: &Token,
        team: Option<&str>,
        deployment: &str,
        lines: usize,
    ) -> P<Vec<LogLine>> {
        Err(PError::NotFound)
    }
    fn vercel_runtime_logs(
        &self,
        token: &Token,
        team: Option<&str>,
        project: &str,
        deployment: &str,
    ) -> P<Listed<LogLine>> {
        Err(PError::NotFound)
    }
    fn vercel_domains(
        &self,
        token: &Token,
        team: Option<&str>,
        project: &str,
    ) -> P<Listed<Domain>> {
        Err(PError::NotFound)
    }

    fn cf_accounts(&self, token: &Token) -> P<Listed<Account>> {
        Err(PError::NotFound)
    }
    fn cf_zones(&self, token: &Token, account: Option<&str>) -> P<Listed<Zone>> {
        Err(PError::NotFound)
    }
    fn cf_workers(&self, token: &Token, account: &str) -> P<Listed<Worker>> {
        Err(PError::NotFound)
    }
    fn cf_pages_projects(&self, token: &Token, account: &str) -> P<Listed<PagesProject>> {
        Err(PError::NotFound)
    }
    fn cf_worker_deployments(
        &self,
        token: &Token,
        account: &str,
        script: &str,
    ) -> P<Listed<Deployment>> {
        Err(PError::NotFound)
    }
    fn cf_pages_deployments(
        &self,
        token: &Token,
        account: &str,
        project: &str,
    ) -> P<Listed<Deployment>> {
        Err(PError::NotFound)
    }
    fn cf_worker_analytics(
        &self,
        token: &Token,
        account: &str,
        script: &str,
        window: Window,
    ) -> P<Vec<WorkerPoint>> {
        Err(PError::NotFound)
    }
    fn cf_zone_traffic(&self, token: &Token, zone: &str, window: Window) -> P<Vec<TrafficPoint>> {
        Err(PError::NotFound)
    }
    fn cf_firewall_events(
        &self,
        token: &Token,
        zone: &str,
        window: Window,
    ) -> P<Vec<FirewallEvent>> {
        Err(PError::NotFound)
    }
    fn cf_worker_logs(
        &self,
        token: &Token,
        account: &str,
        script: &str,
        window: Window,
        limit: usize,
    ) -> P<Listed<LogLine>> {
        Err(PError::NotFound)
    }

    fn sb_projects(&self, token: &Token) -> P<Vec<supabase::Project>> {
        Err(PError::NotFound)
    }
    fn sb_health(
        &self,
        token: &Token,
        project: &str,
        services: &[Service],
    ) -> P<Vec<ServiceHealth>> {
        Err(PError::NotFound)
    }
    fn sb_logs(
        &self,
        token: &Token,
        project: &str,
        source: LogSource,
        window: Window,
        limit: usize,
    ) -> P<Listed<LogLine>> {
        Err(PError::NotFound)
    }
    fn sb_request_counts(
        &self,
        token: &Token,
        project: &str,
        interval: Interval,
    ) -> P<Vec<RequestCount>> {
        Err(PError::NotFound)
    }

    fn gh_head(&self, token: &str, repo: &RepoName, branch: &str) -> G<Commit> {
        Err(GhError::NotFound)
    }
    fn gh_default_branch(&self, token: &str, repo: &RepoName) -> G<String> {
        Err(GhError::NotFound)
    }
    fn gh_latest_run(&self, token: &str, repo: &RepoName, branch: &str) -> G<Option<Run>> {
        Err(GhError::NotFound)
    }
    fn gh_dependabot(&self, token: &str, repo: &RepoName) -> G<Alerts<DependabotAlert>> {
        Err(GhError::NotFound)
    }
    fn gh_code_scanning(&self, token: &str, repo: &RepoName) -> G<Alerts<CodeScanningAlert>> {
        Err(GhError::NotFound)
    }
    fn gh_secret_scanning(&self, token: &str, repo: &RepoName) -> G<Alerts<SecretScanningAlert>> {
        Err(GhError::NotFound)
    }
    fn gh_installations(&self, token: &str) -> G<Vec<Installation>> {
        Err(GhError::NotFound)
    }
    fn gh_installation_repos(&self, token: &str, installation: u64) -> G<Vec<String>> {
        Err(GhError::NotFound)
    }
}

/// The adapters, one client each.
pub(crate) struct Live {
    vercel: Vercel,
    cloudflare: Cloudflare,
    supabase: Supabase,
}

impl Live {
    pub(crate) fn new() -> Live {
        Live {
            vercel: Vercel::new(),
            cloudflare: Cloudflare::new(),
            supabase: Supabase::new(),
        }
    }
}

fn github() -> &'static senvakara_adapters_github::Client {
    crate::github::client()
}

impl ProviderApi for Live {
    fn check(&self, kind: ProviderKind, token: &Token, scope: Option<&str>) -> P<TokenCheck> {
        match kind {
            ProviderKind::Vercel => self.vercel.check_token(token, scope),
            ProviderKind::Cloudflare => self.cloudflare.check_token(token, scope),
            ProviderKind::Supabase => self.supabase.check_token(token, scope),
        }
    }

    fn vercel_projects(&self, token: &Token, team: Option<&str>) -> P<Listed<vercel::Project>> {
        self.vercel.projects(token, team)
    }
    fn vercel_deployments(
        &self,
        token: &Token,
        team: Option<&str>,
        project: &str,
        max: usize,
    ) -> P<Listed<Deployment>> {
        self.vercel.deployments(token, team, project, max)
    }
    fn vercel_build_log(
        &self,
        token: &Token,
        team: Option<&str>,
        deployment: &str,
        lines: usize,
    ) -> P<Vec<LogLine>> {
        self.vercel.build_log(token, team, deployment, lines)
    }
    fn vercel_runtime_logs(
        &self,
        token: &Token,
        team: Option<&str>,
        project: &str,
        deployment: &str,
    ) -> P<Listed<LogLine>> {
        self.vercel.runtime_logs(token, team, project, deployment)
    }
    fn vercel_domains(
        &self,
        token: &Token,
        team: Option<&str>,
        project: &str,
    ) -> P<Listed<Domain>> {
        self.vercel.domains(token, team, project)
    }

    fn cf_accounts(&self, token: &Token) -> P<Listed<Account>> {
        self.cloudflare.accounts(token)
    }
    fn cf_zones(&self, token: &Token, account: Option<&str>) -> P<Listed<Zone>> {
        self.cloudflare.zones(token, account)
    }
    fn cf_workers(&self, token: &Token, account: &str) -> P<Listed<Worker>> {
        self.cloudflare.workers(token, account)
    }
    fn cf_pages_projects(&self, token: &Token, account: &str) -> P<Listed<PagesProject>> {
        self.cloudflare.pages_projects(token, account)
    }
    fn cf_worker_deployments(
        &self,
        token: &Token,
        account: &str,
        script: &str,
    ) -> P<Listed<Deployment>> {
        self.cloudflare.worker_deployments(token, account, script)
    }
    fn cf_pages_deployments(
        &self,
        token: &Token,
        account: &str,
        project: &str,
    ) -> P<Listed<Deployment>> {
        self.cloudflare.pages_deployments(token, account, project)
    }
    fn cf_worker_analytics(
        &self,
        token: &Token,
        account: &str,
        script: &str,
        window: Window,
    ) -> P<Vec<WorkerPoint>> {
        self.cloudflare
            .worker_analytics(token, account, script, window)
    }
    fn cf_zone_traffic(&self, token: &Token, zone: &str, window: Window) -> P<Vec<TrafficPoint>> {
        self.cloudflare.zone_traffic(token, zone, window)
    }
    fn cf_firewall_events(
        &self,
        token: &Token,
        zone: &str,
        window: Window,
    ) -> P<Vec<FirewallEvent>> {
        self.cloudflare.firewall_events(token, zone, window)
    }
    fn cf_worker_logs(
        &self,
        token: &Token,
        account: &str,
        script: &str,
        window: Window,
        limit: usize,
    ) -> P<Listed<LogLine>> {
        self.cloudflare
            .worker_logs(token, account, script, window, limit)
    }

    fn sb_projects(&self, token: &Token) -> P<Vec<supabase::Project>> {
        self.supabase.projects(token)
    }
    fn sb_health(
        &self,
        token: &Token,
        project: &str,
        services: &[Service],
    ) -> P<Vec<ServiceHealth>> {
        self.supabase.health(token, project, services)
    }
    fn sb_logs(
        &self,
        token: &Token,
        project: &str,
        source: LogSource,
        window: Window,
        limit: usize,
    ) -> P<Listed<LogLine>> {
        self.supabase.logs(token, project, source, window, limit)
    }
    fn sb_request_counts(
        &self,
        token: &Token,
        project: &str,
        interval: Interval,
    ) -> P<Vec<RequestCount>> {
        self.supabase.request_counts(token, project, interval)
    }

    fn gh_head(&self, token: &str, repo: &RepoName, branch: &str) -> G<Commit> {
        github().head(token, repo, branch)
    }
    fn gh_default_branch(&self, token: &str, repo: &RepoName) -> G<String> {
        github().repo(token, repo).map(|repo| repo.default_branch)
    }
    fn gh_latest_run(&self, token: &str, repo: &RepoName, branch: &str) -> G<Option<Run>> {
        github().latest_run(token, repo, branch)
    }
    fn gh_dependabot(&self, token: &str, repo: &RepoName) -> G<Alerts<DependabotAlert>> {
        github().dependabot_alerts(token, repo)
    }
    fn gh_code_scanning(&self, token: &str, repo: &RepoName) -> G<Alerts<CodeScanningAlert>> {
        github().code_scanning_alerts(token, repo)
    }
    fn gh_secret_scanning(&self, token: &str, repo: &RepoName) -> G<Alerts<SecretScanningAlert>> {
        github().secret_scanning_alerts(token, repo)
    }
    fn gh_installations(&self, token: &str) -> G<Vec<Installation>> {
        github().installations(token)
    }
    fn gh_installation_repos(&self, token: &str, installation: u64) -> G<Vec<String>> {
        github()
            .installation_repos(token, installation)
            .map(|repos| repos.into_iter().map(|repo| repo.full_name).collect())
    }
}
