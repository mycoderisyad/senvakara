//! Where an alert points ("jump to cause") and what the desktop shows as
//! a notification. The decision is pure: the state machine already says
//! which transitions notify (started, resolved, a reminder after the
//! repeat interval, No data; none while muted); this module words them,
//! hides rule and subject when the privacy setting asks for generic text
//! ("1 alert in Shop"), and sums up a batch after the app started or a
//! host came back, so a restart does not fire ten notifications at once.

use senvakara_monitor_core::rules::{Severity, Transition, TransitionKind};
use serde::{Deserialize, Serialize};

const MINUTE_MS: i64 = 60_000;

/// What "jump to cause" opens for an alert.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "to")]
pub enum JumpTarget {
    /// The chart of a signal of a component or host, around the alert.
    Chart {
        app_id: String,
        component_id: Option<String>,
        host_id: Option<String>,
        signal: String,
        from_ms: i64,
        to_ms: i64,
    },
    /// The logs of a component or host at the alert's time. `source` is
    /// `service`, `security`, `access` or `provider`.
    Log {
        app_id: String,
        component_id: Option<String>,
        host_id: Option<String>,
        source: String,
        at_ms: i64,
    },
    /// The Deploys tab at a deployment or run.
    Deploy {
        app_id: String,
        component_id: String,
        deployment: Option<String>,
    },
    /// The Security tab of a repository.
    Security {
        app_id: String,
        component_id: String,
    },
    /// An issue of an error project: `component_id` is the error project
    /// component (its locator is the hub's project id) and `issue` the
    /// hub's issue id in decimal, for `App::monitoring_hub_issue`, when the
    /// alert names one (a new issue or a regression; an error spike does
    /// not).
    Issue {
        app_id: String,
        component_id: String,
        issue: Option<String>,
    },
}

/// What the alert is about, for [`target`].
pub(crate) struct Cause<'a> {
    pub app_id: &'a str,
    pub component_id: Option<&'a str>,
    pub host_id: Option<&'a str>,
    pub signal: &'a str,
    pub first_ms: i64,
    pub last_ms: i64,
    /// A deployment id, a run page or an issue id, when one is known.
    pub detail: Option<&'a str>,
}

/// Where the alert of `cause` points.
pub(crate) fn target(cause: &Cause<'_>) -> JumpTarget {
    let app_id = cause.app_id.to_string();
    let component = cause.component_id.map(str::to_string);
    let host = cause.host_id.map(str::to_string);
    let log = |source: &str| JumpTarget::Log {
        app_id: app_id.clone(),
        component_id: component.clone(),
        host_id: host.clone(),
        source: source.into(),
        at_ms: cause.first_ms,
    };
    let signal = cause.signal;
    match (signal, &component) {
        ("deploy.state" | "ci.last_conclusion", Some(id)) => JumpTarget::Deploy {
            app_id,
            component_id: id.clone(),
            deployment: cause.detail.map(str::to_string),
        },
        ("security.critical_dependency_alerts", Some(id)) => JumpTarget::Security {
            app_id,
            component_id: id.clone(),
        },
        (s, Some(id)) if s.starts_with("errors.") => JumpTarget::Issue {
            app_id,
            component_id: id.clone(),
            issue: cause.detail.map(str::to_string),
        },
        ("service.state", _) => log("service"),
        ("database.health", _) => log("provider"),
        (s, _) if s.starts_with("security.") => log("security"),
        (s, _) if s.starts_with("access.") => log("access"),
        _ => JumpTarget::Chart {
            app_id,
            component_id: component,
            host_id: host,
            signal: signal.into(),
            from_ms: cause.first_ms.saturating_sub(15 * MINUTE_MS),
            to_ms: cause.last_ms.saturating_add(5 * MINUTE_MS),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    Started,
    Resolved,
    Repeat,
    NoData,
}

/// One alert transition the notifier may tell.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AlertNotice {
    pub app_id: String,
    pub app: String,
    pub rule: String,
    pub severity: Severity,
    /// The component's or host's name.
    pub subject: String,
    pub kind: NoticeKind,
    pub at_ms: i64,
    pub target: JumpTarget,
}

/// A desktop notification, worded.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Notification {
    pub title: String,
    pub body: String,
    pub severity: Severity,
    /// Set when it is about one app.
    pub app_id: Option<String>,
    /// Set when it is about one alert.
    pub target: Option<JumpTarget>,
}

/// The notice a transition gives, or `None` when it does not notify (the
/// end of a No data, a muted rule, the end of an event).
pub(crate) fn notice_kind(transition: &Transition) -> Option<NoticeKind> {
    if !transition.notify {
        return None;
    }
    match transition.kind {
        TransitionKind::StartedFiring => Some(NoticeKind::Started),
        TransitionKind::Resolved => Some(NoticeKind::Resolved),
        TransitionKind::RepeatDue => Some(NoticeKind::Repeat),
        TransitionKind::NoDataStarted => Some(NoticeKind::NoData),
        TransitionKind::NoDataEnded => None,
    }
}

fn one(notice: &AlertNotice, generic: bool) -> Notification {
    let (title, body) = if generic {
        let body = match notice.kind {
            NoticeKind::Resolved => format!("1 alert resolved in {}", notice.app),
            _ => format!("1 alert in {}", notice.app),
        };
        ("Senvakara".to_string(), body)
    } else {
        let what = match notice.kind {
            NoticeKind::Started => "Started",
            NoticeKind::Resolved => "Resolved",
            NoticeKind::Repeat => "Still firing",
            NoticeKind::NoData => "No data",
        };
        (
            format!("{}: {}", notice.rule, notice.subject),
            format!("{what} in {}.", notice.app),
        )
    };
    Notification {
        title,
        body,
        severity: notice.severity,
        app_id: Some(notice.app_id.clone()),
        target: Some(notice.target.clone()),
    }
}

/// One line for many alerts: "3 alerts in Shop, Blog". Rules and subjects
/// are never named, whatever the privacy setting.
pub(crate) fn summary(count: usize, apps: &[String], severity: Severity) -> Notification {
    let mut names: Vec<&str> = Vec::new();
    for app in apps {
        if !names.contains(&app.as_str()) {
            names.push(app);
        }
    }
    let noun = if count == 1 { "alert" } else { "alerts" };
    Notification {
        title: "Senvakara".into(),
        body: format!("{count} {noun} in {}", names.join(", ")),
        severity,
        app_id: None,
        target: None,
    }
}

/// The notifications for `notices`: one each, or one summary for a batch
/// of two or more right after a start or a reconnect (`catch_up`).
pub fn notifications(notices: &[AlertNotice], generic: bool, catch_up: bool) -> Vec<Notification> {
    if catch_up && notices.len() >= 2 {
        let apps: Vec<String> = notices.iter().map(|n| n.app.clone()).collect();
        let loudest = notices
            .iter()
            .map(|n| n.severity)
            .max()
            .unwrap_or(Severity::Info);
        return vec![summary(notices.len(), &apps, loudest)];
    }
    notices.iter().map(|n| one(n, generic)).collect()
}
