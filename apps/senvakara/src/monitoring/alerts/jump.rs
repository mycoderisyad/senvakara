//! "Jump to cause": where an alert points, in words, and the tab that shows it.

use senvakara_app::monitoring::JumpTarget;

use super::super::chart::{moment_text, stretch_text, OffsetFn};
use super::super::tabs::Tab;

/// The stretch of log lines shown around the moment an alert names.
const LOG_MARGIN_MS: i64 = 5 * 60_000;

/// What a jump does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) tab: Tab,
    /// The time range the tab is set to, in Unix milliseconds.
    pub(super) range: Option<(i64, i64)>,
    /// The component the tab shows.
    pub(super) component: Option<String>,
    /// The issue the Errors tab opens, as the hub's id.
    pub(super) issue: Option<String>,
}

/// Where `target` leads. The security alerts of a repository are drawn on the Deploys tab,
/// beside its runs; an issue opens on the Errors tab, in the project of its component.
pub(super) fn plan(target: &JumpTarget) -> Plan {
    match target {
        JumpTarget::Chart {
            component_id,
            from_ms,
            to_ms,
            ..
        } => Plan {
            tab: Tab::Metrics,
            range: Some((*from_ms, *to_ms)),
            component: component_id.clone(),
            issue: None,
        },
        JumpTarget::Log {
            component_id,
            source,
            at_ms,
            ..
        } => {
            let tab = match source.as_str() {
                "security" => Tab::Security,
                "access" => Tab::Access,
                "provider" => Tab::Deploys,
                _ => Tab::Logs,
            };
            Plan {
                range: matches!(tab, Tab::Logs | Tab::Access)
                    .then_some((at_ms - LOG_MARGIN_MS, at_ms + LOG_MARGIN_MS)),
                tab,
                component: component_id.clone(),
                issue: None,
            }
        }
        JumpTarget::Deploy { component_id, .. } | JumpTarget::Security { component_id, .. } => {
            Plan {
                tab: Tab::Deploys,
                range: None,
                component: Some(component_id.clone()),
                issue: None,
            }
        }
        JumpTarget::Issue {
            component_id,
            issue,
            ..
        } => Plan {
            tab: Tab::Errors,
            range: None,
            component: Some(component_id.clone()),
            issue: issue.clone(),
        },
    }
}

/// What "Jump to cause" will open, said under the entry's actions.
pub(super) fn jump_label(target: &JumpTarget, offset: OffsetFn) -> String {
    match target {
        JumpTarget::Chart { from_ms, to_ms, .. } => format!(
            "Opens the Metrics tab at {}.",
            stretch_text(*from_ms, *to_ms, offset)
        ),
        JumpTarget::Log { at_ms, .. } => {
            let tab = plan(target).tab.label();
            format!(
                "Opens the {tab} tab around {}.",
                moment_text(*at_ms, offset)
            )
        }
        JumpTarget::Deploy { .. } => "Opens the Deploys tab at this component.".to_string(),
        JumpTarget::Security { .. } => {
            "Opens the security alerts of the repository on the Deploys tab.".to_string()
        }
        JumpTarget::Issue { issue: Some(_), .. } => {
            "Opens the issue on the Errors tab.".to_string()
        }
        JumpTarget::Issue { issue: None, .. } => {
            "Opens the issues of the project on the Errors tab.".to_string()
        }
    }
}

/// What is said when the app has no source for the tab a jump leads to.
pub(super) fn no_tab(tab: Tab) -> String {
    format!(
        "This app has no source for the {} tab any more, so the cause cannot be opened.",
        tab.label()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(_: i64) -> i64 {
        0
    }

    fn chart() -> JumpTarget {
        JumpTarget::Chart {
            app_id: "a1".into(),
            component_id: Some("c1".into()),
            host_id: None,
            signal: "cpu.percent".into(),
            from_ms: 1_800_000_000_000,
            to_ms: 1_800_000_900_000,
        }
    }

    fn log(source: &str) -> JumpTarget {
        JumpTarget::Log {
            app_id: "a1".into(),
            component_id: None,
            host_id: Some("h1".into()),
            source: source.into(),
            at_ms: 1_800_000_000_000,
        }
    }

    #[test]
    fn a_chart_opens_metrics_with_the_alerts_time_range_and_component() {
        assert_eq!(
            plan(&chart()),
            Plan {
                tab: Tab::Metrics,
                range: Some((1_800_000_000_000, 1_800_000_900_000)),
                component: Some("c1".into()),
                issue: None,
            }
        );
        assert!(jump_label(&chart(), &utc).starts_with("Opens the Metrics tab at "));
    }

    #[test]
    fn a_log_opens_the_tab_of_its_source_around_the_moment() {
        let service = plan(&log("service"));
        assert_eq!(service.tab, Tab::Logs);
        assert_eq!(
            service.range,
            Some((1_800_000_000_000 - 300_000, 1_800_000_000_000 + 300_000))
        );
        assert_eq!(plan(&log("access")).tab, Tab::Access);
        let security = plan(&log("security"));
        assert_eq!(security.tab, Tab::Security);
        assert_eq!(security.range, None, "the Security tab has no time range");
        assert_eq!(plan(&log("provider")).tab, Tab::Deploys);
        assert!(jump_label(&log("security"), &utc).starts_with("Opens the Security tab around "));
    }

    #[test]
    fn a_deployment_and_a_repository_alert_open_deploys_at_the_component() {
        let deploy = JumpTarget::Deploy {
            app_id: "a1".into(),
            component_id: "c2".into(),
            deployment: None,
        };
        let security = JumpTarget::Security {
            app_id: "a1".into(),
            component_id: "c3".into(),
        };
        assert_eq!(plan(&deploy).component, Some("c2".to_string()));
        assert_eq!(plan(&security).tab, Tab::Deploys);
    }

    #[test]
    fn an_issue_opens_the_errors_tab_at_its_project_and_issue() {
        let issue = |issue: Option<&str>| JumpTarget::Issue {
            app_id: "a1".into(),
            component_id: "c4".into(),
            issue: issue.map(str::to_string),
        };
        let one = plan(&issue(Some("17")));
        assert_eq!(one.tab, Tab::Errors);
        assert_eq!(one.component.as_deref(), Some("c4"));
        assert_eq!(one.issue.as_deref(), Some("17"));
        assert_eq!(one.range, None);
        assert_eq!(plan(&issue(None)).issue, None);
        assert_eq!(
            jump_label(&issue(Some("17")), &utc),
            "Opens the issue on the Errors tab."
        );
        assert!(jump_label(&issue(None), &utc).starts_with("Opens the issues of the project"));
        assert!(no_tab(Tab::Metrics).contains("the Metrics tab"));
    }
}
