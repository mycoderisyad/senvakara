//! Detail probes (ADR-038, WF-PROD-33): what a node's service is doing in a
//! few rows (unit state, listening ports, containers, database answer,
//! host resources), read by fixed, reviewed scripts of this crate. Each
//! script prints `SV_DETAIL <kind> <key>=<value> ...` lines with every value
//! percent-encoded.
//!
//! The kinds a signed-in user may read join the per-host health batch
//! (one exec per host, never a timer of their own). The root-only kinds
//! (`fw`, `journal`) never do: they run only from an explicit on-demand call
//! with the host's sudo password. Nothing a node or the user typed becomes
//! script text: the few values a probe needs (unit, compose project, app
//! folder, ports) are checked here and reach it as quoted `export` lines.

mod parse;
mod scripts;
mod summary;

pub use parse::{parse_detail_batch, parse_details};
pub use scripts::ROOT_DETAIL_SCRIPT;
pub use summary::summary;

use crate::facts::PackageManager;
use crate::graph::{Binding, EdgeKind, Workflow};
use crate::module::{
    valid_app_dir, valid_project, valid_unit, BindKind, Executor, Module, ParamKind,
};
use crate::params::{check_params, shell_quote, ParamValue};
use crate::Catalog;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Detail lines kept per node.
pub const MAX_DETAIL_LINES: usize = 32;
/// Detail bytes kept per host and call.
pub const MAX_DETAIL_BYTES: usize = 64 * 1024;
/// Longest detail line; a longer one is dropped whole.
pub const MAX_DETAIL_LINE: usize = 512;
/// Longest value once decoded and cleaned.
pub const MAX_DETAIL_VALUE: usize = 200;
/// Seconds the details of one node may take in the user batch.
pub const DETAIL_SECS: u32 = 10;
/// Seconds the on-demand root call may take.
pub const ROOT_DETAIL_SECS: u64 = 20;

/// Modules whose nodes offer the firewall rules on demand (they change them).
const FW_MODULES: [&str; 2] = ["networking.firewall", "security.ssh_hardening"];

/// A kind of detail probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetailKind {
    /// The systemd unit's state, or the compose project's containers.
    Service,
    /// Listening sockets of the service, or of its port settings.
    Ports,
    /// The compose project's containers with image, health and ports.
    Container,
    /// Whether the database answers, and its version.
    Db,
    /// Load, memory and free disk of the host.
    Res,
    /// Firewall rules (root only).
    Fw,
    /// The last lines of the unit's journal (root only).
    Journal,
}

impl DetailKind {
    pub const ALL: [Self; 7] = [
        Self::Service,
        Self::Ports,
        Self::Container,
        Self::Db,
        Self::Res,
        Self::Fw,
        Self::Journal,
    ];

    /// The word in manifests and on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Ports => "ports",
            Self::Container => "container",
            Self::Db => "db",
            Self::Res => "res",
            Self::Fw => "fw",
            Self::Journal => "journal",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == word)
    }

    /// Needs root: never in the user batch, never in Watch.
    pub fn root_only(self) -> bool {
        matches!(self, Self::Fw | Self::Journal)
    }

    /// The keys a row of this kind may carry; others are ignored.
    pub(crate) fn keys(self) -> &'static [&'static str] {
        match self {
            Self::Service => &[
                "unit",
                "active",
                "sub",
                "since",
                "pid",
                "memory",
                "restarts",
                "container",
                "state",
                "health",
                "docker",
            ],
            Self::Ports => &["proto", "addr", "port", "listening"],
            Self::Container => &[
                "name", "image", "state", "health", "status", "ports", "docker",
            ],
            Self::Db => &["engine", "ready", "version", "auth"],
            Self::Res => &[
                "load1",
                "load5",
                "load15",
                "cpus",
                "mem_total_kb",
                "mem_avail_kb",
                "disk_total_kb",
                "disk_free_kb",
                "path",
                "path_free_kb",
            ],
            Self::Fw => &["tool", "active", "zone", "ports", "services", "line"],
            Self::Journal => &["line"],
        }
    }
}

/// The rows one kind of probe printed for a node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDetail {
    pub kind: DetailKind,
    pub rows: Vec<BTreeMap<String, String>>,
}

/// The kinds a node of `module` offers: a host anchor its resources; a
/// firewall or SSH-hardening node the firewall rules; a service the kinds
/// its `[service]` names.
pub fn offered(module: &Module) -> Vec<DetailKind> {
    let m = &module.manifest;
    if m.binds == Some(BindKind::Host) {
        return vec![DetailKind::Res];
    }
    if FW_MODULES.contains(&m.id.as_str()) {
        return vec![DetailKind::Fw];
    }
    m.service
        .iter()
        .flat_map(|s| &s.details)
        .filter_map(|word| DetailKind::parse(word))
        .collect()
}

/// What the probes of one node need to know, each value checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetailTarget {
    /// The module id, which picks the database probe.
    pub module: String,
    pub unit: Option<String>,
    pub project: Option<String>,
    /// The app folder of a compose service.
    pub dir: Option<String>,
    /// Values of the node's `port` settings.
    pub ports: Vec<u16>,
}

impl DetailTarget {
    /// The target of a node of `module` with checked `params`, on a host
    /// with `pkg`. A value that does not pass its check is left out.
    pub fn of(
        module: &Module,
        params: &BTreeMap<String, ParamValue>,
        pkg: Option<PackageManager>,
    ) -> Self {
        let m = &module.manifest;
        let service = m.service.as_ref();
        let ports = m
            .params
            .iter()
            .filter(|p| p.kind == ParamKind::Port)
            .filter_map(|p| match params.get(&p.name) {
                Some(ParamValue::Int(n)) => u16::try_from(*n).ok().filter(|n| *n > 0),
                _ => None,
            })
            .collect();
        Self {
            module: m.id.clone(),
            unit: service
                .and_then(|s| s.unit_for(pkg))
                .filter(|u| valid_unit(u))
                .map(str::to_string),
            project: service
                .and_then(|s| s.project.clone())
                .filter(|p| valid_project(p)),
            dir: service
                .and_then(|s| s.dir.clone())
                .filter(|d| valid_app_dir(d)),
            ports,
        }
    }

    /// The quoted `export SV_DETAIL_*` lines of the probe script.
    pub(crate) fn exports(&self) -> String {
        let mut out = format!("export SV_DETAIL_MODULE={}\n", shell_quote(&self.module));
        let mut put = |name: &str, value: Option<&str>| {
            if let Some(v) = value {
                out.push_str(&format!("export SV_DETAIL_{name}={}\n", shell_quote(v)));
            }
        };
        put("UNIT", self.unit.as_deref());
        put("PROJECT", self.project.as_deref());
        put("DIR", self.dir.as_deref());
        let ports: Vec<String> = self.ports.iter().map(u16::to_string).collect();
        put("PORTS", Some(&ports.join(" ")));
        out
    }
}

/// The user-level details of one node of a workflow on an SSH host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailProbe {
    pub node_id: String,
    pub host_id: String,
    /// Never a root-only kind.
    pub kinds: Vec<DetailKind>,
    pub target: DetailTarget,
}

/// The host a node runs on: its own binding for a host anchor, else the
/// anchor its "runs on" connection reaches.
pub fn node_host(wf: &Workflow, node_id: &str) -> Option<String> {
    let node = wf.node(node_id)?;
    if let Some(Binding::Host { host_id }) = &node.binding {
        return Some(host_id.clone());
    }
    wf.edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Target && e.from == node_id)
        .find_map(|e| match wf.node(&e.to).and_then(|n| n.binding.as_ref()) {
            Some(Binding::Host { host_id }) => Some(host_id.clone()),
            _ => None,
        })
}

/// Every node of the workflow on an SSH host that offers user-level
/// details, with them. Root-only kinds are left out here, whatever the
/// manifest lists; so is a node awaiting review (ADR-040).
pub fn detail_probes(
    wf: &Workflow,
    catalog: &Catalog,
    pkgs: &BTreeMap<String, PackageManager>,
) -> Vec<DetailProbe> {
    let mut out = Vec::new();
    for node in &wf.nodes {
        let Some(module) = catalog.get(&node.module) else {
            continue;
        };
        let anchor = module.manifest.binds == Some(BindKind::Host);
        if !anchor && module.manifest.executor != Executor::SshScript {
            continue;
        }
        let kinds: Vec<DetailKind> = offered(module)
            .into_iter()
            .filter(|k| !k.root_only())
            .collect();
        if kinds.is_empty() || crate::review::awaits_review(node) {
            continue;
        }
        let Some(host_id) = node_host(wf, &node.id) else {
            continue;
        };
        let params = check_params(&module.manifest.params, &node.params).unwrap_or_default();
        let target = DetailTarget::of(module, &params, pkgs.get(&host_id).copied());
        out.push(DetailProbe {
            node_id: node.id.clone(),
            host_id,
            kinds,
            target,
        });
    }
    out
}

/// The detail part of a host's health batch: for each probe a section
/// `SV_DETAILS <index>` holding at most [`MAX_DETAIL_LINES`] lines of
/// [`MAX_DETAIL_LINE`] bytes, each probe in its own bounded subshell that
/// reads no stdin; then `SV_DETAILS_END`. Root-only kinds are dropped here
/// too, so no caller can put them in a batch.
pub fn detail_batch(probes: &[&DetailProbe]) -> String {
    let mut out = String::new();
    for (i, probe) in probes.iter().enumerate() {
        let kinds: Vec<DetailKind> = probe
            .kinds
            .iter()
            .copied()
            .filter(|k| !k.root_only())
            .collect();
        let script = scripts::user_script(&probe.target, &kinds);
        out.push_str(&format!(
            "echo 'SV_DETAILS {i}'\n\
             timeout -k 2 {DETAIL_SECS} bash -c {} sv-detail </dev/null 2>/dev/null \
             | LC_ALL=C grep -a '^SV_DETAIL ' | head -n {MAX_DETAIL_LINES} | cut -b 1-{}\n",
            shell_quote(&script),
            MAX_DETAIL_LINE + 1
        ));
    }
    out.push_str("echo 'SV_DETAILS_END'\n");
    out
}

/// The arguments of [`ROOT_DETAIL_SCRIPT`] after its `$0`: the unit (or an
/// empty word), then the root-only kinds asked for, each once. Fails when a
/// kind is not root-only or the node does not offer it.
pub fn root_detail_args(
    offered: &[DetailKind],
    asked: &[DetailKind],
    target: &DetailTarget,
) -> Result<Vec<String>, String> {
    if asked.is_empty() {
        return Err("choose at least one detail to read".into());
    }
    let mut args = vec![target.unit.clone().unwrap_or_default()];
    for kind in asked {
        if !kind.root_only() {
            return Err(format!(
                "{} is read with the node's state, not with the sudo password",
                kind.as_str()
            ));
        }
        if !offered.contains(kind) {
            return Err(format!("this node does not offer {}", kind.as_str()));
        }
        if *kind == DetailKind::Journal && target.unit.is_none() {
            return Err("this node has no systemd unit to read the journal of".into());
        }
        if !args.iter().any(|a| a == kind.as_str()) {
            args.push(kind.as_str().to_string());
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests;
