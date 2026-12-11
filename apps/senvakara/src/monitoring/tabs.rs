//! The tabs of one app. A tab is listed only when its feature is built and the app has a
//! source for it, so no tab is ever empty.
//!
//! A later task adds a tab here (a variant, its entry in [`ALL`] and its arm in
//! [`Tab::has_source`]), draws it in a file of its own under `ui/screens/monitoring/`, and
//! fills it from a child module of its own.

use senvakara_app::monitoring::ComponentRecord;

use super::wording::has_resource_use;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Overview,
    Metrics,
    Logs,
}

/// Every tab that is built, in the order of the strip.
const ALL: [Tab; 3] = [Tab::Overview, Tab::Metrics, Tab::Logs];

impl Tab {
    /// The id the view switches on (`Monitoring.tab`).
    pub(super) fn id(self) -> &'static str {
        match self {
            Tab::Overview => "overview",
            Tab::Metrics => "metrics",
            Tab::Logs => "logs",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
            Tab::Metrics => "Metrics",
            Tab::Logs => "Logs",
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
            // Logs are read over SSH: a component off any host has none here. What a host
            // cannot read is said on the tab.
            Tab::Logs => components
                .iter()
                .any(|component| component.host_id.is_some()),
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
            [Tab::Overview, Tab::Metrics, Tab::Logs]
        );
    }

    #[test]
    fn a_site_or_a_hosted_component_brings_no_metrics_tab() {
        let site = component("web_server_site", Some("h1"));
        let hosted = component("provider_deployment", None);
        assert_eq!(available(&[&site, &hosted]), [Tab::Overview, Tab::Logs]);
        assert_eq!(available(&[&hosted]), [Tab::Overview]);
    }

    #[test]
    fn a_tab_is_found_again_by_its_id() {
        for tab in ALL {
            assert_eq!(Tab::from_id(tab.id()), Some(tab));
        }
        assert_eq!(Tab::from_id("deploys"), None);
    }
}
