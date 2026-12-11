//! The tabs of one app. A tab is listed only when its feature is built and the app has a
//! source for it, so no tab is ever empty.
//!
//! A later task adds a tab here (a variant, its entry in [`ALL`] and its arm in
//! [`Tab::has_source`]), draws it in a file of its own under `ui/screens/monitoring/`, and
//! fills it from a child module of its own.

use senvakara_app::monitoring::ComponentRecord;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Overview,
}

/// Every tab that is built, in the order of the strip.
const ALL: [Tab; 1] = [Tab::Overview];

impl Tab {
    /// The id the view switches on (`Monitoring.tab`).
    pub(super) fn id(self) -> &'static str {
        match self {
            Tab::Overview => "overview",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
        }
    }

    pub(super) fn from_id(id: &str) -> Option<Tab> {
        ALL.into_iter().find(|tab| tab.id() == id)
    }

    /// Whether an app with these components has something to show on the tab.
    fn has_source(self, _components: &[&ComponentRecord]) -> bool {
        match self {
            Tab::Overview => true,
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
    fn a_component_brings_no_tab_whose_feature_is_not_built() {
        let unit = component("service.systemd", Some("h1"));
        assert_eq!(available(&[&unit]), [Tab::Overview]);
    }

    #[test]
    fn a_tab_is_found_again_by_its_id() {
        for tab in ALL {
            assert_eq!(Tab::from_id(tab.id()), Some(tab));
        }
        assert_eq!(Tab::from_id("logs"), None);
    }
}
