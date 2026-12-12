//! The collectors of the agent (MON-IMPL-35, `MONITORING.md` §4.3, §5.1).
//!
//! - [`HostCollector`]: `/proc/stat`, `meminfo`, `uptime`, `loadavg`,
//!   `diskstats`, `net/dev`, `pressure/*` and the space of each mounted
//!   block-device filesystem.
//! - [`CgroupCollector`]: every unit (`system.slice/*.service`) and
//!   container (`system.slice/docker-<id>.scope`, or `docker/<id>` of the
//!   cgroupfs driver) of the cgroup v2 tree. A v1 or hybrid host gives one
//!   event saying so, never zeros.
//!
//! - [`ContainerWatch`]: names, state, restarts and health of the
//!   containers, through the read-only Docker gate (`docker.rs`).
//!
//! The host and cgroup collectors parse with the parsers the agentless source uses
//! (`senvakara_monitor_core::procfs` and `::cgroup`), so a value is the
//! same whichever way it was read; `tests.rs` proves it over the captures
//! of Ubuntu 24.04 and Fedora 45. Rates are computed between two ticks of
//! the collector, over the seconds between them.
//!
//! Every read goes through [`Files`], capped per file, so tests feed
//! fixture directories and a hostile or odd file cannot grow the agent.
//! Values are stored as integers in the scale of their signal
//! (`protocol::series_unit`): percent and load in hundredths, bytes, rates,
//! counts and seconds as they are.

mod cgroups;
mod docker;
mod files;
mod host;
mod space;

pub use cgroups::CgroupCollector;
pub use docker::ContainerWatch;
pub use files::{Files, Space, SystemFiles, CGROUP_FILE_CAP, PROC_FILE_CAP};
pub use host::HostCollector;

use senvakara_monitor_core::model::{SeriesKey, Signal, Subject};
use senvakara_monitor_core::protocol::{signal_scale, to_fixed};

use crate::collector::Sample;

/// The sample of `signal` for `subject`, in the signal's scale; `None`
/// for a value that is not a finite number.
fn sample(subject: &Subject, signal: Signal, value: f64) -> Option<Sample> {
    let key = SeriesKey::new(subject.clone(), signal);
    to_fixed(value, signal_scale(signal)).map(|fixed| Sample::new(key.name(), fixed))
}

/// Pushes the samples of `values` that are known.
fn push_all(out: &mut Vec<Sample>, subject: &Subject, values: &[(Signal, Option<f64>)]) {
    for (signal, value) in values {
        if let Some(sample) = value.and_then(|v| sample(subject, *signal, v)) {
            out.push(sample);
        }
    }
}

#[cfg(test)]
mod tests;
