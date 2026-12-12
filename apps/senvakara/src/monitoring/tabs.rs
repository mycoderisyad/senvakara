//! The tabs of one app. A tab is listed only when its feature is built and the app has a
//! source for it, so no tab is ever empty.
//!
//! A later task adds a tab here (a variant, its entry in [`ALL`] and its arm in
//! [`Tab::has_source`]), draws it in a file of its own under `ui/screens/monitoring/`, and
//! fills it from a child module of its own.

use senvakara_app::monitoring::ComponentRecord;

use super::wording::has_resource_use;

/// The kind of a component whose access log the Access tab counts.
pub(super) const SITE_KIND: &str = "web_server_site";

/// The kind of a component the hub checks from outside: the Uptime tab shows its checks.
pub(super) const ENDPOINT_KIND: &str = "web_endpoint";
/// The kind of a component that stands for an error project of the hub.
pub(super) const ERROR_PROJECT_KIND: &str = "error_project";

/// The kinds of component a provider answers for: the Deploys tab reads those.
const PROVIDER_KINDS: [&str; 3] = ["provider_deployment", "managed_database", "repository"];

/// Whether `component` is hosted by a provider or is a repository.
pub(super) fn is_provider(component: &ComponentRecord) -> bool {
    PROVIDER_KINDS.contains(&component.kind.as_str())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Overview,
    Metrics,
    Uptime,
    Logs,
    Errors,
    Access,
    Security,
    Deploys,
    Alerts,
}

/// Every tab that is built, in the order of the strip.
const ALL: [Tab; 9] = [
    Tab::Overview,
    Tab::Metrics,
    Tab::Uptime,
    Tab::Logs,
    Tab::Errors,
    Tab::Access,
    Tab::Security,
    Tab::Deploys,
    Tab::Alerts,
];

impl Tab {
    /// The id the view switches on (`Monitoring.tab`).
    pub(super) fn id(self) -> &'static str {
        match self {
            Tab::Overview => "overview",
            Tab::Metrics => "metrics",
            Tab::Uptime => "uptime",
            Tab::Errors => "errors",
            Tab::Logs => "logs",
            Tab::Access => "access",
            Tab::Security => "security",
            Tab::Deploys => "deploys",
            Tab::Alerts => "alerts",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
            Tab::Metrics => "Metrics",
            Tab::Uptime => "Uptime",
            Tab::Errors => "Errors",
            Tab::Logs => "Logs",
            Tab::Access => "Access",
            Tab::Security => "Security",
            Tab::Deploys => "Deploys",
            Tab::Alerts => "Alerts",
        }
    }

    pub(super) fn from_id(id: &str) -> Option<Tab> {
        ALL.into_iter().find(|tab| tab.id() == id)
    }

    /// Whether an app with these components has something to show on the tab.
    fn has_source(self, components: &[&ComponentRecord]) -> bool {
        match self {
            Tab::Overview => true,
            // Charts need a service on a host: its live values come over SSH.
            Tab::Metrics => components
                .iter()
                .any(|component| component.host_id.is_some() && has_resource_use(&component.kind)),
            // Logs and the security of a host are read over SSH: a component off any host
            // has none here. What a host cannot read is said on the tab.
            Tab::Logs | Tab::Security => components
                .iter()
                .any(|component| component.host_id.is_some()),
            // The hub checks a web endpoint from outside; the tab says so when no check is
            // linked to it yet.
            Tab::Uptime => components
                .iter()
                .any(|component| component.kind == ENDPOINT_KIND),
            // Issues are read from the hub project an error project component stands for.
            Tab::Errors => components
                .iter()
                .any(|component| component.kind == ERROR_PROJECT_KIND),
            // Requests are counted from the access log of a web server site on a host.
            Tab::Access => components
                .iter()
                .any(|component| component.host_id.is_some() && component.kind == SITE_KIND),
            // Deployments, runs and provider data come from a hosted component or a
            // repository.
            Tab::Deploys => components.iter().any(|component| is_provider(component)),
            // Every component brings its default rules, so an app with one has alerts.
            Tab::Alerts => !components.is_empty(),
        }
    }
}

/// The tabs of an app with these components, in the order of the strip.
pub(super) fn available(components: &[&ComponentRecord]) -> Vec<Tab> {
    ALL.into_iter()
        .filter(|tab| tab.has_source(components))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn component(kind: &str, host: Option<&str>) -> ComponentRecord {
        ComponentRecord {
            id: "c1".into(),
            app_id: "a1".into(),
            name: "web".into(),
            kind: kind.into(),
            host_id: host.map(str::to_string),
            locator: "web.service".into(),
            sources: vec!["agentless".into()],
            confirmed: true,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn an_app_without_components_has_only_its_overview() {
        assert_eq!(available(&[]), [Tab::Overview]);
    }

    #[test]
    fn metrics_appears_with_the_first_service_on_a_host() {
        let unit = component("service.systemd", Some("h1"));
        assert_eq!(
            available(&[&unit]),
            [
                Tab::Overview,
                Tab::Metrics,
                Tab::Logs,
                Tab::Security,
                Tab::Alerts
            ]
        );
    }

    #[test]
    fn a_site_or_a_hosted_component_brings_no_metrics_tab() {
        let site = component("web_server_site", Some("h1"));
        let hosted = component("provider_deployment", None);
        assert_eq!(
            available(&[&site, &hosted]),
            [
                Tab::Overview,
                Tab::Logs,
                Tab::Access,
                Tab::Security,
                Tab::Deploys,
                Tab::Alerts
            ]
        );
        assert_eq!(
            available(&[&hosted]),
            [Tab::Overview, Tab::Deploys, Tab::Alerts]
        );
    }

    #[test]
    fn access_needs_a_web_server_site_on_a_host() {
        let unit = component("service.systemd", Some("h1"));
        let detached = component("web_server_site", None);
        assert!(!available(&[&unit, &detached]).contains(&Tab::Access));
        let site = component("web_server_site", Some("h1"));
        assert!(available(&[&unit, &site]).contains(&Tab::Access));
    }

    #[test]
    fn a_tab_is_found_again_by_its_id() {
        for tab in ALL {
            assert_eq!(Tab::from_id(tab.id()), Some(tab));
        }
        assert_eq!(Tab::from_id("traces"), None);
    }

    #[test]
    fn uptime_needs_a_web_endpoint_and_errors_an_error_project() {
        let unit = component("service.systemd", Some("h1"));
        let tabs = available(&[&unit]);
        assert!(!tabs.contains(&Tab::Uptime) && !tabs.contains(&Tab::Errors));
        let endpoint = component("web_endpoint", None);
        let project = component("error_project", None);
        assert_eq!(
            available(&[&endpoint, &project]),
            [Tab::Overview, Tab::Uptime, Tab::Errors, Tab::Alerts]
        );
    }

    #[test]
    fn deploys_needs_a_hosted_component_or_a_repository() {
        let unit = component("service.systemd", Some("h1"));
        assert!(!available(&[&unit]).contains(&Tab::Deploys));
        for kind in ["provider_deployment", "managed_database", "repository"] {
            let hosted = component(kind, None);
            assert!(
                available(&[&unit, &hosted]).contains(&Tab::Deploys),
                "{kind}"
            );
        }
    }
}
