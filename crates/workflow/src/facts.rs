//! Host facts (ADR-035): what one read-only probe found about a host's
//! system. [`FACTS_SCRIPT`] runs once per probe as the signed-in user (never
//! sudo) through `bash -s` and prints `SV_FACT <key> <value>` lines;
//! [`parse_facts`] reads them into [`HostFacts`]. The app caches the result
//! per host and passes the system to scripts as `SV_HOST_*`.

use crate::params::shell_quote;
use serde::{Deserialize, Serialize};

/// The fixed, reviewed probe. Reviewed text, not built from input.
pub const FACTS_SCRIPT: &str = include_str!("../facts/facts.sh");
/// `SV_FACT` lines read at most; a longer output is not a facts report.
pub const MAX_FACT_LINES: usize = 64;
/// Characters kept of one value.
pub const MAX_FACT_VALUE: usize = 200;

/// The package manager scripts install with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageManager {
    Apt,
    Dnf,
    Apk,
    Pacman,
    Zypper,
}

impl PackageManager {
    /// The word the probe prints and scripts read as `SV_HOST_PKG`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apt => "apt",
            Self::Dnf => "dnf",
            Self::Apk => "apk",
            Self::Pacman => "pacman",
            Self::Zypper => "zypper",
        }
    }

    fn parse(word: &str) -> Option<Self> {
        [Self::Apt, Self::Dnf, Self::Apk, Self::Pacman, Self::Zypper]
            .into_iter()
            .find(|p| p.as_str() == word)
    }
}

/// The group whose members may use sudo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminGroup {
    Sudo,
    Wheel,
}

/// The SELinux mode, when SELinux is there at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeLinux {
    Enforcing,
    Permissive,
    Disabled,
}

/// The firewall tool that is installed (whether it is on is not read).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Firewall {
    Ufw,
    Firewalld,
    Nftables,
}

/// What a facts probe found. `None` means the probe did not say, or said
/// `none`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostFacts {
    /// `/etc/os-release` `ID`, such as `debian` or `fedora`.
    pub os_id: Option<String>,
    /// `/etc/os-release` `VERSION_ID`, such as `12` or `24.04`.
    pub os_version: Option<String>,
    /// `/etc/os-release` `ID_LIKE`, such as `rhel centos fedora`.
    pub os_like: Option<String>,
    /// `/etc/os-release` `PRETTY_NAME`.
    pub os_pretty: Option<String>,
    /// `uname -m`, such as `x86_64` or `aarch64`.
    pub arch: Option<String>,
    pub pkg: Option<PackageManager>,
    /// `systemd`, or the name of process 1.
    pub init: Option<String>,
    /// Whether the sudo binary is installed (never whether it works).
    pub sudo: Option<bool>,
    pub admin_group: Option<AdminGroup>,
    pub docker: Option<bool>,
    /// Whether `docker compose` (the plugin) answers.
    pub compose: Option<bool>,
    /// `systemd-detect-virt`, such as `kvm`; `None` on bare metal or when
    /// it cannot tell without root.
    pub virt: Option<String>,
    pub selinux: Option<SeLinux>,
    pub firewall: Option<Firewall>,
    pub mem_mb: Option<u64>,
    /// SHA-256 of `/etc/machine-id`, lowercase hex; the id itself never
    /// leaves the host.
    pub machine_id_sha256: Option<String>,
    /// The account the probe ran as.
    pub user: Option<String>,
    pub uid: Option<u32>,
}

impl HostFacts {
    /// `ID` and `VERSION_ID`, when the probe read both.
    pub fn os(&self) -> Option<(&str, &str)> {
        Some((self.os_id.as_deref()?, self.os_version.as_deref()?))
    }

    /// Whether the probe said anything at all.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Reads the output of [`FACTS_SCRIPT`]. Lines that are not `SV_FACT`
/// lines (a noisy login shell) and keys it does not know are ignored; the
/// first value of a key wins; at most [`MAX_FACT_LINES`] fact lines are
/// read, each value is cut to [`MAX_FACT_VALUE`] characters and cleaned of
/// control characters. A value that is not one of the expected words or
/// numbers is dropped.
pub fn parse_facts(output: &str) -> HostFacts {
    let mut facts = HostFacts::default();
    let mut seen = std::collections::BTreeSet::new();
    for line in output
        .lines()
        .filter_map(|l| l.strip_prefix("SV_FACT "))
        .take(MAX_FACT_LINES)
    {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        let key = key.trim();
        if !seen.insert(key.to_string()) {
            continue;
        }
        let value = clean(value);
        let text = (!value.is_empty() && value != "none").then(|| value.clone());
        let yes_no = match value.as_str() {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        };
        match key {
            "os_id" => facts.os_id = text.filter(|v| plain_word(v)),
            "os_version" => facts.os_version = text.filter(|v| plain_word(v)),
            "os_like" => facts.os_like = text,
            "os_pretty" => facts.os_pretty = text,
            "arch" => facts.arch = text.filter(|v| plain_word(v)),
            "pkg" => facts.pkg = PackageManager::parse(&value),
            "init" => facts.init = text.filter(|v| plain_word(v)),
            "sudo" => facts.sudo = yes_no,
            "admin_group" => {
                facts.admin_group = match value.as_str() {
                    "sudo" => Some(AdminGroup::Sudo),
                    "wheel" => Some(AdminGroup::Wheel),
                    _ => None,
                }
            }
            "docker" => facts.docker = yes_no,
            "compose" => facts.compose = yes_no,
            "virt" => facts.virt = text.filter(|v| plain_word(v)),
            "selinux" => {
                facts.selinux = match value.as_str() {
                    "enforcing" => Some(SeLinux::Enforcing),
                    "permissive" => Some(SeLinux::Permissive),
                    "disabled" => Some(SeLinux::Disabled),
                    _ => None,
                }
            }
            "firewall" => {
                facts.firewall = match value.as_str() {
                    "ufw" => Some(Firewall::Ufw),
                    "firewalld" => Some(Firewall::Firewalld),
                    "nftables" => Some(Firewall::Nftables),
                    _ => None,
                }
            }
            "mem_mb" => facts.mem_mb = value.parse().ok(),
            "machine_id_sha256" => {
                let hex = value.len() == 64
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
                facts.machine_id_sha256 = hex.then_some(value);
            }
            "user" => facts.user = text.filter(|v| plain_word(v)),
            "uid" => facts.uid = value.parse().ok(),
            _ => {}
        }
    }
    facts
}

/// One value: control characters gone, trimmed, at most
/// [`MAX_FACT_VALUE`] characters.
fn clean(value: &str) -> String {
    let text: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_FACT_VALUE)
        .collect();
    text.trim().to_string()
}

/// A word an id, version, architecture or user name may be: letters,
/// digits and `._+-` only.
fn plain_word(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// `export` lines that tell a script which system it runs on:
/// `SV_HOST_PKG`, `SV_HOST_OS_ID`, `SV_HOST_OS_VERSION` and `SV_HOST_INIT`,
/// empty when not known. Quoted like every other setting.
pub fn host_exports(facts: Option<&HostFacts>) -> String {
    let pkg = facts.and_then(|f| f.pkg).map_or("", PackageManager::as_str);
    let get = |pick: fn(&HostFacts) -> Option<&String>| {
        facts.and_then(pick).map_or(String::new(), Clone::clone)
    };
    format!(
        "export SV_HOST_PKG={}\nexport SV_HOST_OS_ID={}\nexport SV_HOST_OS_VERSION={}\nexport SV_HOST_INIT={}\n",
        shell_quote(pkg),
        shell_quote(&get(|f| f.os_id.as_ref())),
        shell_quote(&get(|f| f.os_version.as_ref())),
        shell_quote(&get(|f| f.init.as_ref())),
    )
}

#[cfg(test)]
mod tests;
