//! The Monitoring section's service (MON-IMPL-11..14): apps and their
//! components, the scan that proposes components on a host, and live
//! resource use of what was added.
//!
//! - Storage: `senvakara_storage` (schema v11). An app holds components;
//!   a component on a host is located by a checked
//!   [`senvakara_monitor_core::scan::Locator`].
//! - The scan proposes; only `App::monitoring_confirm` adds.
//! - Live values come from the scheduler, the only timer of the section:
//!   one read-only exec per watched host per interval while the section
//!   is on screen, never a prompt.
//!
//! The scheduler starts on first use and lives in `monitor::Monitor`, so
//! `App` keeps its fields.

mod access;
mod agent;
mod alerts;
mod api;
mod background;
mod collect;
mod connections;
mod hub;
mod live;
mod logs;
mod providers;
mod scheduler;
mod security;
mod views;

#[cfg(test)]
mod tests;

use std::sync::{Arc, OnceLock};

pub use access::{
    hint_sentence, AccessLogView, AccessSignalsView, AccessView, Rotation, ACCESS_TIMEOUT,
    ACCESS_WINDOW_BYTES, SIGNALS_SPAN_SECS, SIGNALS_WINDOW_BYTES, TOP_ROWS,
};
pub use agent::{
    AgentOptions, AgentRun, AgentState, AgentStatus, HistoryPoint, HistoryScope, HistorySeries,
    HistoryView,
};
pub use alerts::{
    notifications, AlertEvent, AlertNotice, AlertSettings, InboxEventView, InboxView, JumpTarget,
    NoticeKind, Notification, RemovedDefault, RuleEdit, RuleView, UnreadCount,
};
pub use background::{BackgroundView, MarkedHost};
pub use connections::{
    CheckOutcome, ConnectionState, ConnectionView, ProviderKind, ProviderPermissions,
};
pub use hub::{
    CheckDraft, CheckSaved, CheckStatusView, CheckView, ChecksView, EndpointState, EventView,
    HeartbeatToken, HubOptions, HubState, HubStatus, IssueDetailView, IssueFilter, IssuePage,
    ProjectCreated, ProjectView, Publish, QuotaView, ResultsView, UploadTokenView, MAX_CHECK_HOURS,
    MAX_CHECK_RESULTS, MAX_ISSUE_PAGE,
};
pub use logs::{
    Cut, HistogramView, LogRunId, LogScope, LogSearch, LogSourceView, LogTail, NamedFile,
    NotReadable, QueryProblem, Resume, ResumeFrom, SearchEvent, SourceOutcome, SourceSpec,
    TailEvent, TailState, MAX_RESULTS, PAGE_LINES, SEARCH_LINE_CAP, SOURCE_TIMEOUT,
    TAIL_STOP_BOUND,
};
pub use providers::{
    AlertList, DeployEntry, DeployGap, DeployItem, DeploysView, DiscoverItem, DomainView, Fetched,
    HealthView, LogEntry, LogQuery, LogsView, Reason, SecurityAlert, SecurityAlertsView,
    ServiceHealthView, TrafficPointView, TrafficView, Unavailable,
};
pub use scheduler::{Budget, MIN_INTERVAL};
pub use security::{
    CertView, EventCount, HostSecurityView, PartView, SecurityScope, SecurityView, SummaryView,
    CERT_NO_HOST,
};
pub use senvakara_monitor_core::access::{
    AccessReport, AgentClasses, ResponseTimes, SeriesPoint, StatusClasses, TopList, TopRow,
};
pub use senvakara_monitor_core::cgroup::CgroupVersion;
pub use senvakara_monitor_core::envelope as error_event;
pub use senvakara_monitor_core::grouping::{Issue, IssueState};
pub use senvakara_monitor_core::logline::{
    Labels, Level, LogLine, Position, SourceKind, Timestamp,
};
pub use senvakara_monitor_core::protocol::{
    AvailabilityAnswer, BodyMatch, CheckSpec, EventSummary, HourRow, HttpMethod, HttpTarget,
    IncidentRow, IncidentsPage, IssueAction, IssueRow, IssueSort, MaintenanceEntry, ReleaseMaps,
    ResultsTier, SourceMapRow, SourceMapsList, Target,
};
pub use senvakara_monitor_core::rules::{Condition, Rule, Severity, TransitionKind, Value};
pub use senvakara_monitor_core::scan::{Proposal, Unseen};
pub use senvakara_monitor_core::security::{
    AddressScope, Detail, EventKind, Listener, ListenerProcess, PendingUpdates, Protocol,
    SecurityEvent, SecurityPart, SudoDetail, UpdateTool,
};
pub use senvakara_monitor_core::security::{CertExpiry, CertState};
pub use senvakara_monitor_core::uptime::{
    Availability, CheckResult, MaintenanceWindow, Outcome as CheckResultOutcome, Status,
    StatusWindow,
};
pub use senvakara_storage::{AppRecord, ComponentRecord, NamedFileRecord};
pub use views::{
    AppRef, AppSummary, ComponentPick, ComponentUse, HostSummary, LiveEvent, ProposalView,
    ScanView, UseState, WatchId, WatchScope,
};

use crate::App;
use collect::SshCollector;
use scheduler::Scheduler;

/// The section's state inside `monitor::Monitor`.
#[derive(Default)]
pub struct Service {
    scheduler: OnceLock<Arc<Scheduler>>,
    /// Running log searches and tails (MON-IMPL-17, 18).
    logs: logs::State,
    /// Access signals kept for one interval (MON-IMPL-19).
    access: access::State,
    /// Previous security snapshots per host, this session only
    /// (MON-IMPL-20).
    security: security::State,
    connections: connections::State,
    providers: providers::State,
    alerts: alerts::State,
    background: background::State,
    /// The host agents (MON-IMPL-40).
    agent: agent::State,
    /// The hub's client side (MON-IMPL-45, 49, 50).
    hub: hub::State,
}

impl Service {
    fn scheduler(&self, app: &Arc<App>) -> &Arc<Scheduler> {
        self.scheduler.get_or_init(|| {
            let scheduler = Scheduler::new(
                app.rt.clone(),
                Arc::new(SshCollector::new(app)),
                Budget::default(),
            );
            // Every host outcome also feeds the alert engine.
            scheduler.set_observer(alerts::observer(app));
            scheduler
        })
    }

    fn budget(&self, app: &Arc<App>) -> Budget {
        self.scheduler(app).budget()
    }
}
