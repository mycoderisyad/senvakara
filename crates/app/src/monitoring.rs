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

mod alerts;
mod api;
mod background;
mod collect;
mod connections;
mod live;
mod providers;
mod scheduler;
mod views;

#[cfg(test)]
mod tests;

use std::sync::{Arc, OnceLock};

pub use alerts::{
    notifications, AlertEvent, AlertNotice, AlertSettings, InboxEventView, InboxView, JumpTarget,
    NoticeKind, Notification, RemovedDefault, RuleEdit, RuleView, UnreadCount,
};
pub use background::{BackgroundView, MarkedHost};
pub use connections::{
    CheckOutcome, ConnectionState, ConnectionView, ProviderKind, ProviderPermissions,
};
pub use providers::{
    AlertList, DeployEntry, DeployGap, DeployItem, DeploysView, DiscoverItem, DomainView, Fetched,
    HealthView, LogEntry, LogQuery, LogsView, Reason, SecurityAlert, SecurityView,
    ServiceHealthView, TrafficPointView, TrafficView, Unavailable,
};
pub use scheduler::{Budget, MIN_INTERVAL};
pub use senvakara_monitor_core::cgroup::CgroupVersion;
pub use senvakara_monitor_core::rules::{Condition, Rule, Severity};
pub use senvakara_monitor_core::scan::{Proposal, Unseen};
pub use senvakara_storage::{AppRecord, ComponentRecord};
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
    connections: connections::State,
    providers: providers::State,
    alerts: alerts::State,
    background: background::State,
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
