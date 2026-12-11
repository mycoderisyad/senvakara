//! What the Monitoring section's front end sends and sees.

use senvakara_monitor_core::cgroup::CgroupVersion;
use senvakara_monitor_core::procfs::Metrics;
use senvakara_monitor_core::scan::{Proposal, Unseen};
use senvakara_storage::AppRecord;
use serde::{Deserialize, Serialize};

/// An app by id and name, where a list only needs to name it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRef {
    pub id: String,
    pub name: String,
}

/// A proposal of a scan with the apps that already watch the same thing
/// on the same host.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProposalView {
    #[serde(flatten)]
    pub proposal: Proposal,
    pub already_in: Vec<AppRef>,
}

/// The outcome of one scan of a host. Nothing in it is stored: the user
/// ticks proposals and confirms them with `App::monitoring_confirm`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScanView {
    pub host_id: String,
    pub cgroup: CgroupVersion,
    /// False on cgroup v1 or hybrid: services and containers can be added
    /// but their resource use reads as not supported.
    pub resource_use_supported: bool,
    /// True when the scan ran as root.
    pub root: bool,
    /// False when the output was cut; `unseen` then says so.
    pub complete: bool,
    pub proposals: Vec<ProposalView>,
    /// What the SSH user could not see, and why.
    pub unseen: Vec<Unseen>,
}

/// One proposal the user ticked, as the scan gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentPick {
    /// The stored kind name, such as `service.systemd`.
    pub kind: String,
    pub name: String,
    pub locator: String,
}

/// What a watch covers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "scope")]
pub enum WatchScope {
    /// The components of one app (the app on screen).
    App { app_id: String },
    /// The components of every app (the All apps view).
    AllApps,
    /// One host and every component on it (the host view).
    Host { host_id: String },
}

/// Handle of a watch, for `App::monitoring_unwatch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WatchId(pub u64);

/// Whether a component's values could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UseState {
    /// Read. A value may still be `None` (CPU needs a second reading).
    Measured,
    /// Not there any more: a stopped unit, a removed or recreated
    /// container, a project with no running container, a free port.
    Gone,
    /// The host cannot give this kind of value (cgroup v1).
    NotSupported,
    /// The SSH user may not read it, or the read was cut.
    Unavailable,
    /// A kind with no resource use of its own (a site).
    NotMeasured,
}

/// Live resource use of one component. A value the read did not give is
/// `None`, and `reason` says why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentUse {
    pub component_id: String,
    pub host_id: String,
    pub state: UseState,
    pub reason: Option<String>,
    /// 100 is one full core, as in `docker stats` and `systemd-cgtop`.
    pub cpu_percent: Option<f64>,
    /// Memory without the inactive file cache, as `docker stats` shows it;
    /// the resident set of a process tree.
    pub memory_bytes: Option<u64>,
    /// `memory.max` when one is set.
    pub memory_limit: Option<u64>,
    pub pids: Option<u64>,
    pub read_bytes_per_sec: Option<f64>,
    pub write_bytes_per_sec: Option<f64>,
    /// True for a bare process: a sum over the process tree found from its
    /// port or name, not a cgroup.
    pub approximate: bool,
}

/// What a watch's sink receives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "event")]
pub enum LiveEvent {
    /// One read of a host: its metrics and the components of the watch on
    /// it.
    Read {
        host_id: String,
        metrics: Metrics,
        components: Vec<ComponentUse>,
    },
    /// The host was not read because that would need the user (a password,
    /// a passphrase or a host key to trust). Monitoring never asks:
    /// `prompted` is always false.
    Skipped {
        host_id: String,
        reason: String,
        prompted: bool,
    },
    /// The read failed; the next try is in `retry_in_secs`.
    Failed {
        host_id: String,
        reason: String,
        retry_in_secs: u64,
    },
}

/// One row of the All apps view: the sum over the app's components of
/// their latest values. A sum is `None` when no component gave that value,
/// and `reason` then says why.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppSummary {
    pub app: AppRecord,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: Option<u64>,
    /// Components with a measured value.
    pub measured: u32,
    /// True when a bare process is part of the sum.
    pub approximate: bool,
    pub reason: Option<String>,
}

/// One row of the host view.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostSummary {
    pub host_id: String,
    pub name: String,
    pub components: u32,
    pub apps: Vec<AppRef>,
    /// The latest metrics of a read while the section was open.
    pub metrics: Option<Metrics>,
    /// Why there are no metrics, or the last skip or failure.
    pub reason: Option<String>,
}
