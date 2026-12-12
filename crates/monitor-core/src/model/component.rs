//! Apps, their components and the sources that fill them (MONITORING.md §4).

use serde::{Deserialize, Serialize};
use std::fmt;

use senvakara_core::HostId;

use super::{AppId, ComponentId, UnknownName};

/// A named group of components that the user watches as one thing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub id: AppId,
    pub name: String,
}

/// How a service on a host runs (MONITORING.md §4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceKind {
    /// One Docker container: its cgroup.
    Container,
    /// A Compose project: the cgroups of its containers.
    ComposeProject,
    /// A systemd unit: its cgroup.
    SystemdUnit,
    /// A process tree found from its port or command line (pm2, nohup).
    BareProcess,
}

impl ServiceKind {
    /// False for a bare process, whose resource use is a sum over a
    /// process tree found by a heuristic: the UI says it is approximate.
    pub fn is_exact(self) -> bool {
        !matches!(self, Self::BareProcess)
    }
}

/// The seven kinds of component of MONITORING.md §4.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum ComponentKind {
    HostService(ServiceKind),
    WebEndpoint,
    WebServerSite,
    ProviderDeployment,
    ManagedDatabase,
    Repository,
    ErrorProject,
}

/// Every kind with its stored name. The names are a stored format: never
/// rename one, add a new one instead.
const KIND_NAMES: [(ComponentKind, &str); 10] = [
    (
        ComponentKind::HostService(ServiceKind::Container),
        "service.container",
    ),
    (
        ComponentKind::HostService(ServiceKind::ComposeProject),
        "service.compose",
    ),
    (
        ComponentKind::HostService(ServiceKind::SystemdUnit),
        "service.systemd",
    ),
    (
        ComponentKind::HostService(ServiceKind::BareProcess),
        "service.process",
    ),
    (ComponentKind::WebEndpoint, "web_endpoint"),
    (ComponentKind::WebServerSite, "web_server_site"),
    (ComponentKind::ProviderDeployment, "provider_deployment"),
    (ComponentKind::ManagedDatabase, "managed_database"),
    (ComponentKind::Repository, "repository"),
    (ComponentKind::ErrorProject, "error_project"),
];

impl ComponentKind {
    /// Every kind, in the order of MONITORING.md §4.1.
    pub fn all() -> impl Iterator<Item = ComponentKind> {
        KIND_NAMES.iter().map(|(kind, _)| *kind)
    }

    /// The stored name, such as `service.systemd`.
    pub fn as_str(self) -> &'static str {
        KIND_NAMES
            .iter()
            .find(|(kind, _)| *kind == self)
            .map_or("", |(_, name)| name)
    }

    /// The kind with that stored name, or `None`.
    pub fn parse(name: &str) -> Option<Self> {
        KIND_NAMES
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(kind, _)| *kind)
    }

    /// True when the component lives on one of the user's hosts, so it
    /// carries a host id and can be read agentless or by an agent.
    pub fn runs_on_host(self) -> bool {
        matches!(self, Self::HostService(_) | Self::WebServerSite)
    }
}

impl fmt::Display for ComponentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<ComponentKind> for String {
    fn from(kind: ComponentKind) -> Self {
        kind.as_str().to_string()
    }
}

impl TryFrom<String> for ComponentKind {
    type Error = UnknownName;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::parse(&name).ok_or_else(|| UnknownName::of(&name))
    }
}

/// What fills a component with data (MONITORING.md §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The desktop, over the host's SSH connection.
    Agentless,
    /// The agent on the component's host.
    Agent,
    /// The agent with the hub roles (uptime checks, error intake).
    Hub,
    /// A provider's HTTPS API, from the desktop.
    Provider,
}

impl Source {
    /// The stored name, such as `agentless`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agentless => "agentless",
            Self::Agent => "agent",
            Self::Hub => "hub",
            Self::Provider => "provider",
        }
    }

    /// The source with that stored name, or `None`.
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Agentless, Self::Agent, Self::Hub, Self::Provider]
            .into_iter()
            .find(|source| source.as_str() == name)
    }

    /// True when the source keeps history while the desktop is away; the
    /// agentless source has live values only.
    pub fn keeps_history(self) -> bool {
        matches!(self, Self::Agent | Self::Hub)
    }
}

/// One monitored thing of an app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Component {
    pub id: ComponentId,
    pub app: AppId,
    /// The name the user sees.
    pub name: String,
    pub kind: ComponentKind,
    /// The host it runs on, for kinds where [`ComponentKind::runs_on_host`].
    pub host: Option<HostId>,
    /// What finds it in its place, by kind: unit name, container id,
    /// Compose project name, port or command line, URL, provider project id,
    /// repository `owner/name`, error project id.
    pub locator: String,
    /// The sources that fill it.
    pub sources: Vec<Source>,
    /// False while a scan proposes it and the user has not confirmed it
    /// (ADR-043: nothing is assigned by name alone).
    pub confirmed: bool,
}

impl Component {
    /// True when one of its sources keeps history, so a chart can show
    /// more than the live window.
    pub fn has_history(&self) -> bool {
        self.sources.iter().any(|source| source.keeps_history())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_round_trips_through_its_stored_name() {
        let kinds: Vec<ComponentKind> = ComponentKind::all().collect();
        assert_eq!(kinds.len(), 10);
        for kind in kinds {
            assert_eq!(ComponentKind::parse(kind.as_str()), Some(kind));
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
            assert_eq!(serde_json::from_str::<ComponentKind>(&json).unwrap(), kind);
        }
        assert_eq!(ComponentKind::parse("service"), None);
    }

    #[test]
    fn an_unknown_kind_name_is_refused_with_a_short_error() {
        let long = format!("\"{}\"", "x".repeat(500));
        let error = serde_json::from_str::<ComponentKind>(&long).unwrap_err();
        assert!(error.to_string().len() < 120);
    }

    #[test]
    fn sources_round_trip_and_only_agents_keep_history() {
        for source in [
            Source::Agentless,
            Source::Agent,
            Source::Hub,
            Source::Provider,
        ] {
            assert_eq!(Source::parse(source.as_str()), Some(source));
        }
        assert!(!Source::Agentless.keeps_history());
        assert!(Source::Agent.keeps_history());
    }

    #[test]
    fn a_bare_process_is_the_only_approximate_service() {
        assert!(ServiceKind::Container.is_exact());
        assert!(!ServiceKind::BareProcess.is_exact());
        assert!(ComponentKind::HostService(ServiceKind::SystemdUnit).runs_on_host());
        assert!(!ComponentKind::Repository.runs_on_host());
    }
}
