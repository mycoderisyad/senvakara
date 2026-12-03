//! Preflight (WF-PROD-23): what would stop a run, or make it go badly,
//! checked before the user confirms it and without changing anything on a
//! host. The app connects, runs [`PREFLIGHT_SCRIPT`] once per host as the
//! signed-in user and checks the sudo password; this module holds the script,
//! reads its output and turns facts into items with a level and a sentence.

use crate::module::{Manifest, Module, ParamKind};
use crate::params::ParamValue;
use crate::validate::{CheckedNode, Problem};
use serde::Serialize;
use std::collections::BTreeSet;

/// Below this much free space on `/` a run is refused.
pub const DISK_BLOCK_MIB: u64 = 200;
/// Below this much free space on `/` the user is warned.
pub const DISK_WARN_MIB: u64 = 1024;
/// Largest `min_memory_mb` a manifest may ask for (1 TiB).
const MAX_MEMORY_MB: u32 = 1024 * 1024;
/// Listening sockets read from one host at most.
const MAX_LISTEN_LINES: usize = 512;

/// The one read-only script preflight runs on a host, as the signed-in user
/// (never sudo): system id and version, free space on `/`, total memory,
/// whether sudo is there, and the TCP ports something listens on. Every
/// line it prints starts with `SV_PF`. Reviewed text, not built from input.
pub const PREFLIGHT_SCRIPT: &str = r#"export LC_ALL=C
if [ -r /etc/os-release ]; then
  sed -n -e 's/^\(ID=.*\)$/SV_PF os \1/p' -e 's/^\(VERSION_ID=.*\)$/SV_PF os \1/p' /etc/os-release
fi
df -Pk / 2>/dev/null | awk 'NR == 2 { print "SV_PF disk_free_kb " $4 }'
awk '$1 == "MemTotal:" { print "SV_PF mem_total_kb " $2 }' /proc/meminfo 2>/dev/null
if command -v sudo >/dev/null 2>&1; then echo "SV_PF sudo yes"; else echo "SV_PF sudo no"; fi
if command -v ss >/dev/null 2>&1 && out=$(ss -ltnH 2>/dev/null); then
  echo "SV_PF ss yes"
  printf '%s\n' "$out" | awk 'NF >= 4 { print "SV_PF listen " $4 }' | head -n 512
else
  echo "SV_PF ss no"
fi
echo "SV_PF end"
"#;

/// How much a preflight item matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// The run cannot start until this is fixed.
    Blocker,
    /// The run can start, but this may make it fail.
    Warning,
    /// Something preflight could not check.
    Info,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blocker => "blocker",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

/// One finding, tied to a host and a node when it is about one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreflightItem {
    pub host_id: Option<String>,
    pub node_id: Option<String>,
    pub level: Level,
    /// A stable name for the kind of finding (`disk_low`, `port_in_use`).
    pub code: &'static str,
    /// A plain sentence for the user.
    pub message: String,
}

/// Every finding, blockers first; `can_run` is false while any blocker is
/// left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreflightReport {
    pub items: Vec<PreflightItem>,
    pub can_run: bool,
}

impl PreflightReport {
    /// A report of `items`, sorted by level and otherwise kept in order.
    pub fn new(mut items: Vec<PreflightItem>) -> Self {
        items.sort_by_key(|i| i.level);
        let can_run = !items.iter().any(|i| i.level == Level::Blocker);
        Self { items, can_run }
    }
}

/// What [`PREFLIGHT_SCRIPT`] reported about a host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreflightFacts {
    /// `/etc/os-release` `ID` and `VERSION_ID`.
    pub os: Option<(String, String)>,
    pub disk_free_kb: Option<u64>,
    pub mem_total_kb: Option<u64>,
    /// Whether `sudo` is installed; `None` when the script did not say.
    pub sudo: Option<bool>,
    /// Whether the listening ports could be read (`ss` is there).
    pub ports_checked: bool,
    pub listening: BTreeSet<u16>,
}

/// Reads the output of [`PREFLIGHT_SCRIPT`]. Lines it does not know are
/// ignored, so a noisy login shell cannot break it.
pub fn parse_host_facts(text: &str) -> PreflightFacts {
    let mut facts = PreflightFacts::default();
    let mut os_release = String::new();
    let mut listens = 0;
    for line in text.lines() {
        let Some(rest) = line.trim_end().strip_prefix("SV_PF ") else {
            continue;
        };
        let (key, value) = rest.split_once(' ').unwrap_or((rest, ""));
        let value = value.trim();
        match key {
            "os" => {
                os_release.push_str(value);
                os_release.push('\n');
            }
            "disk_free_kb" => facts.disk_free_kb = value.parse().ok(),
            "mem_total_kb" => facts.mem_total_kb = value.parse().ok(),
            "sudo" => facts.sudo = Some(value == "yes"),
            "ss" => facts.ports_checked = value == "yes",
            "listen" if listens < MAX_LISTEN_LINES => {
                listens += 1;
                if let Some(port) = listen_port(value) {
                    facts.listening.insert(port);
                }
            }
            _ => {}
        }
    }
    facts.os = crate::module::parse_os_release(&os_release);
    facts
}

/// The port of a local address as `ss` prints it: `0.0.0.0:22`, `[::]:80`,
/// `*:443`, `127.0.0.53%lo:53`.
fn listen_port(address: &str) -> Option<u16> {
    address.rsplit_once(':')?.1.parse().ok().filter(|p| *p > 0)
}

/// The TCP ports `node` will listen on, from the settings its module names
/// in `listens`. A port list entry for UDP only is left out: `ss -ltn` lists
/// TCP.
pub fn listen_ports(node: &CheckedNode, module: &Module) -> Vec<u16> {
    let mut ports = BTreeSet::new();
    for name in &module.manifest.listens {
        match node.params.get(name) {
            Some(ParamValue::Int(n)) => {
                if let Ok(port) = u16::try_from(*n) {
                    ports.insert(port);
                }
            }
            Some(ParamValue::Text(list)) => {
                for entry in list.split_whitespace() {
                    let (port, proto) = entry.split_once('/').unwrap_or((entry, "tcp"));
                    if proto == "tcp" {
                        ports.extend(port.parse::<u16>().ok());
                    }
                }
            }
            _ => {}
        }
    }
    ports.into_iter().collect()
}

/// The findings about one host that the steps in `steps` (each with its
/// module) run on. `needs_root`: some of those steps run as root.
pub fn host_items(
    host_id: &str,
    host: &str,
    facts: &PreflightFacts,
    steps: &[(&CheckedNode, &Module)],
    needs_root: bool,
) -> Vec<PreflightItem> {
    let item = |node: Option<&str>, level, code, message: String| PreflightItem {
        host_id: Some(host_id.to_string()),
        node_id: node.map(str::to_string),
        level,
        code,
        message,
    };
    let mut out = Vec::new();
    for (node, module) in steps {
        let m = &module.manifest;
        if m.os.is_empty() {
            continue;
        }
        match &facts.os {
            None => out.push(item(
                Some(&node.id),
                Level::Blocker,
                "unknown_os",
                format!("{host} has no readable /etc/os-release, so it is not known to be a supported system for {}.", m.name),
            )),
            Some((id, version)) if !m.supports_os(id, version) => out.push(item(
                Some(&node.id),
                Level::Blocker,
                "unsupported_os",
                format!("{} is written for {}; {host} runs {id} {version}.", m.name, m.os_text()),
            )),
            Some(_) => {}
        }
    }
    if needs_root && facts.sudo == Some(false) {
        out.push(item(
            None,
            Level::Blocker,
            "sudo_missing",
            format!("sudo is not installed on {host}, and some steps there run as root."),
        ));
    }
    if let Some((level, code, message)) = disk_item(host, facts) {
        out.push(item(None, level, code, message));
    }
    for (node, module) in steps {
        let Some(min) = module.manifest.min_memory_mb else {
            continue;
        };
        let name = &module.manifest.name;
        match facts.mem_total_kb.map(|kb| kb / 1024) {
            Some(have) if u64::from(min) > have => out.push(item(
                Some(&node.id),
                Level::Warning,
                "memory_low",
                format!("{name} wants at least {min} MiB of memory; {host} has {have} MiB."),
            )),
            Some(_) => {}
            None => out.push(item(
                Some(&node.id),
                Level::Info,
                "memory_unknown",
                format!("The memory of {host} could not be read, so the {min} MiB {name} wants was not checked."),
            )),
        }
    }
    let mut unchecked = false;
    for (node, module) in steps {
        let ports = listen_ports(node, module);
        if ports.is_empty() {
            continue;
        }
        if !facts.ports_checked {
            unchecked = true;
            continue;
        }
        for port in ports.into_iter().filter(|p| facts.listening.contains(p)) {
            out.push(item(
                Some(&node.id),
                Level::Warning,
                "port_in_use",
                format!(
                    "Port {port} is already in use on {host}; {} may not start unless it is its own earlier install.",
                    module.manifest.name
                ),
            ));
        }
    }
    if unchecked {
        out.push(item(
            None,
            Level::Info,
            "ports_unchecked",
            format!(
                "The ports in use on {host} could not be checked, because the ss tool is missing."
            ),
        ));
    }
    out
}

/// The free-space finding about `host`, as level, code and sentence.
fn disk_item(host: &str, facts: &PreflightFacts) -> Option<(Level, &'static str, String)> {
    let Some(kb) = facts.disk_free_kb else {
        let message = format!("The free disk space on {host} could not be read.");
        return Some((Level::Info, "disk_unknown", message));
    };
    let mib = kb / 1024;
    if mib < DISK_BLOCK_MIB {
        let message =
            format!("{host} has only {mib} MiB free on /; free some space before the run.");
        Some((Level::Blocker, "disk_full", message))
    } else if mib < DISK_WARN_MIB {
        let message =
            format!("{host} has only {mib} MiB free on /; an install may run out of space.");
        Some((Level::Warning, "disk_low", message))
    } else {
        None
    }
}

/// The problems that keep a workflow from running, as blockers.
pub fn problem_items(problems: &[Problem]) -> Vec<PreflightItem> {
    problems
        .iter()
        .map(|p| PreflightItem {
            host_id: None,
            node_id: p.node.clone(),
            level: Level::Blocker,
            code: "invalid",
            message: sentence(&p.message),
        })
        .collect()
}

/// `text` with a capital first letter and a full stop.
fn sentence(text: &str) -> String {
    let mut chars = text.trim().chars();
    let mut out: String = chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default();
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

/// Checks the preflight fields of a manifest: `min_memory_mb` in range and
/// every `listens` entry naming a port or port list setting once.
pub(crate) fn check_manifest(m: &Manifest) -> Result<(), String> {
    if m.min_memory_mb
        .is_some_and(|mb| !(1..=MAX_MEMORY_MB).contains(&mb))
    {
        return Err(format!("module {}: min_memory_mb out of range", m.id));
    }
    let mut seen = BTreeSet::new();
    for name in &m.listens {
        let is_port = m
            .params
            .iter()
            .any(|p| &p.name == name && matches!(p.kind, ParamKind::Port | ParamKind::PortList));
        if !is_port || !seen.insert(name.as_str()) {
            return Err(format!(
                "module {}: listens must name port or port list settings, each once",
                m.id
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
