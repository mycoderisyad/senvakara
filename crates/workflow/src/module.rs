//! Module manifests (`module.toml`): what a node does, what it needs and
//! which parameters it takes. The format is Senvakara's own (plan WF §2).

mod icon;
mod service;

pub use icon::IconKey;
pub(crate) use service::{valid_app_dir, valid_project};
pub use service::{valid_unit, Service, ServiceKind, APPS_DIR, DETAIL_KINDS};

use serde::Deserialize;
use std::collections::BTreeMap;

pub const MAX_SCRIPT_LEN: usize = 64 * 1024;
const DEFAULT_TIMEOUT_SECS: u32 = 600;
pub(crate) const MAX_TIMEOUT_SECS: u32 = 3 * 60 * 60;

/// Script files a module may carry, in the order a run uses them.
/// `key.sh` belongs to modules with a [`Manifest::source`]: it makes the
/// deploy key before `check.sh` runs (ADR-032). `rollback.sh` belongs to
/// guarded modules: the host runs it by itself when Senvakara cannot sign in
/// again after the change (see [`Guard`]).
pub const SCRIPT_FILES: [&str; 6] = [
    "key.sh",
    "check.sh",
    "apply.sh",
    "health.sh",
    "remove.sh",
    "rollback.sh",
];
/// Allowed range of [`Guard::rollback_secs`].
pub const GUARD_SECS: std::ops::RangeInclusive<u32> = 60..=900;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub category: Category,
    pub summary: String,
    /// Bumped whenever a bundled script changes, so a run records which
    /// revision it used.
    pub version: u32,
    pub executor: Executor,
    /// For an anchor: the kind of machine it stands for.
    #[serde(default)]
    pub binds: Option<BindKind>,
    /// Supported systems as `<os-release ID>>=<VERSION_ID>`, for example
    /// `debian>=12` (ADR-029). Empty means no restriction.
    #[serde(default)]
    pub os: Vec<String>,
    #[serde(default)]
    pub needs: Vec<Permission>,
    /// A bool parameter that, when true, makes the node need root (used by
    /// the custom script node).
    #[serde(default)]
    pub root_switch: Option<String>,
    /// The scripts come from the node itself, not from bundled files.
    #[serde(default)]
    pub user_scripts: bool,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u32,
    #[serde(default)]
    pub params: Vec<ParamSpec>,
    /// Vendor documentation the steps follow.
    #[serde(default)]
    pub docs_url: Option<String>,
    /// Set for changes that can lock the user out (SSH, firewall).
    #[serde(default)]
    pub guard: Option<Guard>,
    /// The module id of the node this one takes its source from, through
    /// one "uses the service of" connection (ADR-032): the Deploy from
    /// GitHub node names the GitHub repository module.
    #[serde(default)]
    pub source: Option<String>,
    /// Least memory in MiB the host should have; preflight warns below it
    /// (WF-PROD-23).
    #[serde(default)]
    pub min_memory_mb: Option<u32>,
    /// Names of `port` or `port_list` settings holding the ports the module's
    /// service listens on; preflight warns when one is already taken.
    #[serde(default)]
    pub listens: Vec<String>,
    /// Replaces the risk class derived from `needs` and the guard; the
    /// reasons stay (WF-PROD-24).
    #[serde(default)]
    pub risk: Option<crate::risk::Risk>,
    /// The long-running service the module installs, for node actions
    /// (ADR-038).
    #[serde(default)]
    pub service: Option<Service>,
    /// The picture the node shows, `brand:<slug>` or `own:<name>`; the app
    /// resolves it and falls back to the category's icon (WF-PROD-32).
    #[serde(default)]
    pub icon: Option<String>,
    /// Values the scripts print as `SV_OUT` lines, offered as inputs of
    /// later nodes (WF-PROD-34).
    #[serde(default)]
    pub outputs: Vec<crate::outputs::OutputDecl>,
}

/// Anti-lockout for a change to SSH or the firewall (plan WF §4): before
/// `apply.sh` the host schedules `rollback.sh`; Senvakara cancels it only
/// after it signed in again on a new connection. If it cannot, the host
/// undoes the change by itself.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guard {
    /// Seconds after which the host rolls back.
    #[serde(default = "default_rollback_secs")]
    pub rollback_secs: u32,
    /// A `port` parameter holding the SSH port after the change; the new
    /// connection uses it, and Hosts follows once it worked.
    #[serde(default)]
    pub port_param: Option<String>,
}

fn default_rollback_secs() -> u32 {
    180
}

fn default_timeout() -> u32 {
    DEFAULT_TIMEOUT_SECS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Host,
    Security,
    Networking,
    Runtime,
    Database,
    App,
    Deployment,
    Integration,
    Monitoring,
    Automation,
    Android,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Self::Host => "Host",
            Self::Security => "Security",
            Self::Networking => "Networking",
            Self::Runtime => "Runtime",
            Self::Database => "Database",
            Self::App => "App",
            Self::Deployment => "Deployment",
            Self::Integration => "Integration",
            Self::Monitoring => "Monitoring",
            Self::Automation => "Automation",
            Self::Android => "Android",
        }
    }
}

/// How a node is carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Executor {
    /// Stands for a machine; runs nothing itself.
    Anchor,
    /// Bash scripts on a Linux host over SSH.
    SshScript,
    /// ADB commands on an Android device through its route.
    Adb,
    /// Flutter build on this PC, install on an Android device.
    LocalFlutter,
    /// Done by Senvakara itself (waiting).
    Builtin,
    /// Calls to the GitHub API, made by Senvakara from this PC (ADR-032);
    /// runs nothing on a machine.
    Github,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindKind {
    Host,
    LocalPc,
    Device,
}

impl BindKind {
    pub fn of(binding: &crate::graph::Binding) -> Self {
        match binding {
            crate::graph::Binding::Host { .. } => Self::Host,
            crate::graph::Binding::LocalPc => Self::LocalPc,
            crate::graph::Binding::Device { .. } => Self::Device,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Host => "an SSH host",
            Self::LocalPc => "this PC",
            Self::Device => "an Android device",
        }
    }
}

impl Executor {
    /// The anchors a node with this executor may run on.
    pub fn runs_on(self) -> &'static [BindKind] {
        match self {
            Self::Anchor | Self::Github => &[],
            Self::SshScript => &[BindKind::Host],
            Self::Adb | Self::LocalFlutter => &[BindKind::Device],
            Self::Builtin => &[BindKind::Host, BindKind::LocalPc, BindKind::Device],
        }
    }

    /// Whether a node with this executor must be connected to the machine it
    /// runs on. A GitHub node needs none: Senvakara asks GitHub itself.
    pub fn needs_target(self) -> bool {
        !matches!(self, Self::Anchor | Self::Github)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Root,
    Shell,
    Install,
    Network,
}

impl Permission {
    /// The switch the user turns on, as named in the workflow settings.
    pub fn label(self) -> &'static str {
        match self {
            Self::Root => "run as root (sudo)",
            Self::Shell => "run shell commands",
            Self::Install => "install / uninstall",
            Self::Network => "change network and SSH settings",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamSpec {
    /// Lowercase identifier; scripts read it as `SV_<NAME>`.
    pub name: String,
    pub label: String,
    pub kind: ParamKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    #[serde(default)]
    pub min: Option<i64>,
    #[serde(default)]
    pub max: Option<i64>,
    /// Allowed values of a `choice`.
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub max_len: Option<usize>,
    /// Required ending of a `path`, compared case-insensitively (`.apk`).
    #[serde(default)]
    pub suffix: Option<String>,
    #[serde(default)]
    pub help: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamKind {
    /// One line of text.
    Text,
    /// Multi-line text such as a command list.
    Multiline,
    Int,
    Bool,
    Choice,
    Port,
    /// A path on the machine that reads it.
    Path,
    /// An Android application id.
    Package,
    /// A Linux user name.
    UnixUser,
    Hostname,
    /// A value kept in Credential Manager; the graph holds its reference.
    Secret,
    /// One OpenSSH public key line (`ssh-ed25519 AAAA... comment`).
    SshPublicKey,
    /// Ports to open, such as `80/tcp, 443/tcp, 51820/udp`; a bare number
    /// means both protocols.
    PortList,
    /// An `http://` or `https://` address without a user name or password.
    Url,
    /// A systemd unit name such as `nginx.service`.
    SystemdUnit,
    /// A Docker container name or id.
    ContainerName,
    /// An absolute path on the Linux host (`/var/lib`), typed, not browsed.
    HostPath,
    /// A GitHub repository as `owner/name`.
    GithubRepo,
    /// A git branch name such as `main` or `release/2.0`.
    GitBranch,
    /// The id of an SSH host node of the same workflow (WF-PROD-35).
    HostNode,
}

/// A manifest with the files that ship next to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub manifest: Manifest,
    /// Catalog folder, `<category>/<id>`.
    pub path: String,
    pub files: BTreeMap<String, String>,
}

impl Module {
    pub fn is_anchor(&self) -> bool {
        self.manifest.executor == Executor::Anchor
    }

    pub fn param(&self, name: &str) -> Option<&ParamSpec> {
        self.manifest.params.iter().find(|p| p.name == name)
    }

    /// Files besides the scripts (`compose.yml`, ...) that a run uploads
    /// for the scripts to read from `$SV_MODULE_DIR`.
    pub fn extra_files(&self) -> impl Iterator<Item = (&str, &str)> {
        self.files
            .iter()
            .filter(|(name, _)| !name.ends_with(".sh"))
            .map(|(name, text)| (name.as_str(), text.as_str()))
    }

    /// Whether the module can report the health of what it installed.
    pub fn has_health(&self) -> bool {
        self.files.contains_key("health.sh")
    }

    /// A monitoring node (WF-IMPL-10): it installs nothing and only reports, through
    /// `health.sh`, on something already on the host.
    pub fn is_monitor(&self) -> bool {
        self.manifest.category == Category::Monitoring
    }
}

pub(crate) fn valid_ident(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.len() <= 48
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Structural checks a manifest must pass before the catalog accepts it.
pub(crate) fn check_manifest(m: &Manifest, files: &BTreeMap<String, String>) -> Result<(), String> {
    let id_ok = m.id.split('.').count() == 2 && m.id.split('.').all(valid_ident);
    if !id_ok {
        return Err(format!(
            "module id `{}` must look like `category.name`",
            m.id
        ));
    }
    if m.name.trim().is_empty() || m.summary.trim().is_empty() {
        return Err(format!("module {}: name and summary are required", m.id));
    }
    if (m.executor == Executor::Anchor) != m.binds.is_some() {
        return Err(format!(
            "module {}: anchors, and only anchors, set `binds`",
            m.id
        ));
    }
    if !(1..=MAX_TIMEOUT_SECS).contains(&m.timeout_secs) {
        return Err(format!("module {}: timeout_secs out of range", m.id));
    }
    for os in &m.os {
        if parse_os(os).is_none() {
            return Err(format!("module {}: bad os entry `{os}`", m.id));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for p in &m.params {
        let reserved = crate::session::RESERVED_PREFIXES
            .iter()
            .any(|r| p.name.starts_with(r));
        if !valid_ident(&p.name) || reserved || !seen.insert(p.name.as_str()) {
            return Err(format!(
                "module {}: bad or repeated parameter `{}`",
                m.id, p.name
            ));
        }
        if p.kind == ParamKind::Choice && p.options.is_empty() {
            return Err(format!(
                "module {}: choice `{}` has no options",
                m.id, p.name
            ));
        }
    }
    if let Some(switch) = &m.root_switch {
        let is_bool = m
            .params
            .iter()
            .any(|p| &p.name == switch && p.kind == ParamKind::Bool);
        if !is_bool {
            return Err(format!(
                "module {}: root_switch must name a bool parameter",
                m.id
            ));
        }
    }
    crate::variant::check_variants(&m.id, &m.os, files)?;
    service::check(m)?;
    icon::check(m)?;
    crate::source::check_manifest(m, files)?;
    crate::preflight::check_manifest(m)?;
    crate::outputs::check_decls(&m.id, &m.outputs)?;
    let runs_nothing = m.guard.is_none()
        && m.root_switch.is_none()
        && !m.user_scripts
        && !m.needs.contains(&Permission::Root);
    if m.executor == Executor::Github && !runs_nothing {
        return Err(format!(
            "module {}: a github module runs nothing on a machine (no guard, root, root_switch or user_scripts)",
            m.id
        ));
    }
    if let Some(guard) = &m.guard {
        check_guard(m, guard, files)?;
    } else if files.contains_key("rollback.sh") {
        return Err(format!(
            "module {}: rollback.sh needs a [guard] section",
            m.id
        ));
    }
    if m.category == Category::Monitoring {
        return check_monitor(m, files);
    }
    let has_apply = files.contains_key("apply.sh");
    match m.executor {
        Executor::SshScript if !m.user_scripts && !has_apply => Err(format!(
            "module {}: an ssh_script module needs apply.sh",
            m.id
        )),
        Executor::SshScript => Ok(()),
        _ if files.keys().any(|f| f.ends_with(".sh")) => Err(format!(
            "module {}: only ssh_script modules carry scripts",
            m.id
        )),
        _ => Ok(()),
    }
}

/// A monitoring module only reports: a bundled `health.sh` and nothing else that runs, no
/// permission to ask for (it never uses sudo) and no secret setting (a probe never gets one).
fn check_monitor(m: &Manifest, files: &BTreeMap<String, String>) -> Result<(), String> {
    let scripts: Vec<&str> = files
        .keys()
        .map(String::as_str)
        .filter(|f| f.ends_with(".sh"))
        .collect();
    let only_health = scripts == ["health.sh"];
    let plain = m.executor == Executor::SshScript && !m.user_scripts && m.guard.is_none();
    if !only_health || !plain {
        return Err(format!(
            "module {}: a monitoring module is an ssh_script module with health.sh only",
            m.id
        ));
    }
    if !m.needs.is_empty() || m.root_switch.is_some() {
        return Err(format!(
            "module {}: a monitoring module needs no permissions",
            m.id
        ));
    }
    if m.params.iter().any(|p| p.kind == ParamKind::Secret) {
        return Err(format!(
            "module {}: a monitoring module takes no secrets",
            m.id
        ));
    }
    Ok(())
}

fn check_guard(
    m: &Manifest,
    guard: &Guard,
    files: &BTreeMap<String, String>,
) -> Result<(), String> {
    if m.executor != Executor::SshScript || m.user_scripts {
        return Err(format!(
            "module {}: only bundled ssh_script modules are guarded",
            m.id
        ));
    }
    if !files.contains_key("rollback.sh") || !files.contains_key("check.sh") {
        return Err(format!(
            "module {}: a guarded module needs check.sh and rollback.sh",
            m.id
        ));
    }
    if !m.needs.contains(&Permission::Root) || !m.needs.contains(&Permission::Network) {
        return Err(format!(
            "module {}: a guarded module needs root and network",
            m.id
        ));
    }
    if !GUARD_SECS.contains(&guard.rollback_secs) {
        return Err(format!("module {}: rollback_secs out of range", m.id));
    }
    if let Some(port) = &guard.port_param {
        let is_port = m
            .params
            .iter()
            .any(|p| &p.name == port && p.kind == ParamKind::Port);
        if !is_port {
            return Err(format!(
                "module {}: port_param must name a port parameter",
                m.id
            ));
        }
    }
    Ok(())
}

/// `debian>=12` → (`debian`, 12.0). Versions compare as numbers, so
/// `ubuntu>=22.04` matches 22.04 and 24.04.
pub fn parse_os(entry: &str) -> Option<(&str, f64)> {
    let (id, version) = entry.split_once(">=")?;
    let id = id.trim();
    let ok = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let version: f64 = version.trim().parse().ok()?;
    ok.then_some((id, version))
}

/// `ID` and `VERSION_ID` from the text of `/etc/os-release`, quotes
/// removed; `None` when either is missing.
pub fn parse_os_release(text: &str) -> Option<(String, String)> {
    let value = |key: &str| {
        text.lines().find_map(|line| {
            let rest = line.trim().strip_prefix(key)?.strip_prefix('=')?;
            let v = rest.trim().trim_matches(|c| c == '"' || c == '\'');
            (!v.is_empty()).then(|| v.to_string())
        })
    };
    Some((value("ID")?, value("VERSION_ID")?))
}

impl Manifest {
    /// The systems this module runs on, for a message: `Debian 12+, Ubuntu
    /// 22.04+`.
    pub fn os_text(&self) -> String {
        self.os
            .iter()
            .filter_map(|e| e.split_once(">="))
            .map(|(id, version)| {
                let mut chars = id.trim().chars();
                let name: String = chars
                    .next()
                    .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
                    .unwrap_or_default();
                format!("{name} {}+", version.trim())
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Whether a host with this `/etc/os-release` `ID` and `VERSION_ID` may
    /// run the module.
    pub fn supports_os(&self, id: &str, version_id: &str) -> bool {
        if self.os.is_empty() {
            return true;
        }
        let version: Option<f64> = version_id.trim().parse().ok();
        self.os
            .iter()
            .filter_map(|e| parse_os(e))
            .any(|(want, min)| {
                want == id.trim().to_ascii_lowercase() && version.is_some_and(|v| v >= min)
            })
    }
}
