//! Live values of a host and its components from two usage reads
//! (MON-IMPL-13). Pure: the scheduler keeps a [`Previous`] per host and
//! hands each new read here.
//!
//! Rates use the host's own `/proc/uptime` between the two reads, so the
//! network's delay does not bend them. A unit, container or Compose
//! project is its cgroup (v2 only: on v1 it reads as not supported); a
//! bare process is the sum over its process tree, marked approximate.

use std::collections::HashMap;

use senvakara_monitor_core::cgroup::{usage_rates, CgroupVersion, Usage};
use senvakara_monitor_core::procfs::{
    derive, tree_cpu_percent, tree_rss, Metrics, ProcSample, Snapshot,
};
use senvakara_monitor_core::scan::{Locator, TargetRead, UsageRead};

use super::views::{ComponentUse, UseState};

/// What one read leaves for the rates of the next.
#[derive(Debug, Default)]
pub(crate) struct Previous {
    host: Option<Snapshot>,
    clock: Option<f64>,
    /// By locator text, so a target list that changed between two reads
    /// still finds its pairs.
    targets: HashMap<String, TargetRead>,
}

/// One value set per target of `read`, in order, with empty ids, and the
/// host's metrics. Updates `prev` for the next read.
pub(crate) fn measure(
    prev: &mut Previous,
    read: &UsageRead,
    targets: &[Locator],
) -> (Metrics, Vec<ComponentUse>) {
    let secs = match (prev.clock, read.uptime_secs) {
        (Some(before), Some(now)) if now > before => Some(now - before),
        _ => None,
    };
    let metrics = derive(&read.host, prev.host.as_ref().zip(secs), true);
    let ctx = Context {
        cgroup: read.cgroup,
        clk_tck: read.clk_tck,
        secs,
    };
    let uses = targets
        .iter()
        .zip(&read.targets)
        .map(|(locator, now)| one(&ctx, locator, prev.targets.get(&locator.to_text()), now))
        .collect();
    prev.host = Some(read.host.clone());
    prev.clock = read.uptime_secs;
    prev.targets = targets
        .iter()
        .zip(&read.targets)
        .map(|(locator, now)| (locator.to_text(), now.clone()))
        .collect();
    (metrics, uses)
}

struct Context {
    cgroup: CgroupVersion,
    clk_tck: Option<u64>,
    secs: Option<f64>,
}

fn empty(state: UseState, reason: impl Into<String>) -> ComponentUse {
    ComponentUse {
        component_id: String::new(),
        host_id: String::new(),
        state,
        reason: Some(reason.into()),
        cpu_percent: None,
        memory_bytes: None,
        memory_limit: None,
        pids: None,
        read_bytes_per_sec: None,
        write_bytes_per_sec: None,
        approximate: false,
    }
}

const SECOND_READ: &str = "CPU needs a second reading";

fn gone(locator: &Locator) -> String {
    match locator {
        Locator::Unit(name) => format!("{name} is not running"),
        Locator::Container(_) => "The container is gone (stopped, removed or recreated)".into(),
        Locator::Compose(project) => format!("No container of {project} is running"),
        Locator::Port(port) => format!("Nothing listens on port {port}"),
        Locator::Comm(name) => format!("No process named {name} is running"),
        Locator::Site { .. } => "The site is gone".into(),
    }
}

fn one(
    ctx: &Context,
    locator: &Locator,
    before: Option<&TargetRead>,
    now: &TargetRead,
) -> ComponentUse {
    let is_cgroup = matches!(
        locator,
        Locator::Unit(_) | Locator::Container(_) | Locator::Compose(_)
    );
    if is_cgroup && !ctx.cgroup.is_supported() && !matches!(now, TargetRead::Missing) {
        return empty(
            UseState::NotSupported,
            "Resource use per service needs cgroup v2; this host runs cgroup v1",
        );
    }
    match now {
        TargetRead::Cgroup { usage } => {
            let before = match before {
                Some(TargetRead::Cgroup { usage }) => Some(usage.as_ref()),
                _ => None,
            };
            cgroup(usage, before, ctx.secs)
        }
        TargetRead::Members { members } => {
            let before = match before {
                Some(TargetRead::Members { members }) => members.as_slice(),
                _ => &[],
            };
            project(members, before, ctx.secs)
        }
        TargetRead::Processes { processes } => {
            let before = match before {
                Some(TargetRead::Processes { processes }) => Some(processes.as_slice()),
                _ => None,
            };
            tree(processes, before, ctx)
        }
        TargetRead::Gone => empty(UseState::Gone, gone(locator)),
        TargetRead::Denied => empty(
            UseState::Unavailable,
            "Docker refused to list the project's containers: the SSH user needs the docker group",
        ),
        TargetRead::NoPid => empty(
            UseState::Unavailable,
            "The program on this port belongs to another user or to systemd \
             socket activation; its use needs root to read",
        ),
        TargetRead::NotMeasured => empty(
            UseState::NotMeasured,
            "A site has no resource use of its own: see its web server",
        ),
        TargetRead::Missing => empty(UseState::Unavailable, "The read was cut short"),
    }
}

fn cgroup(now: &Usage, before: Option<&Usage>, secs: Option<f64>) -> ComponentUse {
    let rates = before
        .zip(secs)
        .map(|(before, secs)| usage_rates(before, now, secs));
    let cpu = rates.as_ref().and_then(|r| r.cpu_percent);
    ComponentUse {
        state: UseState::Measured,
        reason: cpu.is_none().then(|| SECOND_READ.to_string()),
        cpu_percent: cpu,
        memory_bytes: now.memory_without_cache(),
        memory_limit: now.memory_max.and_then(|max| max.bytes()),
        pids: now.pids,
        read_bytes_per_sec: rates.as_ref().and_then(|r| r.read_bytes_per_sec),
        write_bytes_per_sec: rates.as_ref().and_then(|r| r.write_bytes_per_sec),
        ..empty(UseState::Measured, "")
    }
}

fn add(sum: Option<f64>, value: Option<f64>) -> Option<f64> {
    match (sum, value) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

fn project(now: &[(String, Usage)], before: &[(String, Usage)], secs: Option<f64>) -> ComponentUse {
    let mut sum = ComponentUse {
        reason: None,
        ..empty(UseState::Measured, "")
    };
    let mut paired = 0;
    for (id, usage) in now {
        let prev = before.iter().find(|(seen, _)| seen == id).map(|(_, u)| u);
        paired += usize::from(prev.is_some());
        let one = cgroup(usage, prev, secs);
        sum.cpu_percent = add(sum.cpu_percent, one.cpu_percent);
        sum.read_bytes_per_sec = add(sum.read_bytes_per_sec, one.read_bytes_per_sec);
        sum.write_bytes_per_sec = add(sum.write_bytes_per_sec, one.write_bytes_per_sec);
        sum.memory_bytes = Some(sum.memory_bytes.unwrap_or(0) + one.memory_bytes.unwrap_or(0));
        sum.pids = Some(sum.pids.unwrap_or(0) + one.pids.unwrap_or(0));
    }
    sum.reason = if paired == 0 {
        Some(SECOND_READ.into())
    } else if paired < now.len() {
        Some("A container started since the last reading: its CPU is not in the sum yet".into())
    } else {
        None
    };
    sum
}

fn tree(now: &[ProcSample], before: Option<&[ProcSample]>, ctx: &Context) -> ComponentUse {
    let cpu = match (before, ctx.secs, ctx.clk_tck) {
        (Some(before), Some(secs), Some(clk)) => tree_cpu_percent(before, now, secs, clk),
        _ => None,
    };
    let approximate = "Approximate: the sum over the process tree found from its port or name";
    ComponentUse {
        state: UseState::Measured,
        reason: Some(match cpu {
            Some(_) => approximate.to_string(),
            None => format!("{approximate}. {SECOND_READ}"),
        }),
        cpu_percent: cpu,
        memory_bytes: tree_rss(now),
        pids: Some(now.len() as u64),
        approximate: true,
        ..empty(UseState::Measured, "")
    }
}

#[cfg(test)]
mod tests;
