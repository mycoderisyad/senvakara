//! Pending security updates from unprivileged package-manager runs.
//!
//! - apt: `apt-get --simulate dist-upgrade` (observed to work as an
//!   unprivileged user in MON-SPIKE-03 with `upgrade`; the simulation needs
//!   no lock). One line per package, `Inst <name> [<old>] (<new> <origin>,
//!   <origin> [<arch>])`, where an origin is `<label>:<version>/<suite>`. A
//!   package is a security update when one of its origins is a suite ending
//!   in `-security` (`noble-security`, Debian's `bookworm-security`).
//!   `dist-upgrade` rather than `upgrade`, because a kernel security update
//!   that pulls a new package is held back by `upgrade`. `apt list
//!   --upgradable` is not used: apt states that its output is not stable.
//! - dnf5 (Fedora 41 on, Fedora 45 in the spike): `dnf5 advisory list
//!   --security --json`, a JSON array of `{name, type, severity, nevra,
//!   buildtime}` (dnf5-advisory(8), "JSON output").
//! - dnf 4 (RHEL 8 and 9): `dnf updateinfo list --security`, one line per
//!   advisory and package: `<advisory> <severity>/Sec. <nevra>` (dnf(8)).
//!   dnf5's table (`Name Type Severity Package Issued`) is read the same
//!   way when it arrives instead of JSON.
//!
//! The count is of packages, the names are unique and sorted.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::UpdateTool;

/// Most package names kept.
const MAX_PACKAGES: usize = 1000;
/// Longest package name kept.
const MAX_PACKAGE_BYTES: usize = 128;

/// Pending updates of one host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpdates {
    pub tool: UpdateTool,
    /// Every pending update, when the tool says (apt only).
    pub total: Option<usize>,
    /// Packages with a pending security update.
    pub security: usize,
    /// Their names, sorted, at most 1000.
    pub packages: Vec<String>,
    /// Security advisories behind them (dnf only).
    pub advisories: Option<usize>,
    /// Lines or entries that did not read.
    pub unparsed: usize,
}

impl PendingUpdates {
    /// Parses the output of the command [`super::updates_commands`] ran for
    /// `tool`.
    pub fn parse(tool: UpdateTool, output: &str) -> PendingUpdates {
        match tool {
            UpdateTool::Apt => apt(output),
            UpdateTool::Dnf5 if output.trim_start().starts_with('[') => dnf5_json(output),
            UpdateTool::Dnf5 | UpdateTool::Dnf => dnf_text(tool, output),
        }
    }
}

fn apt(output: &str) -> PendingUpdates {
    let mut total = 0;
    let mut security = BTreeSet::new();
    let mut unparsed = 0;
    for line in output.lines() {
        let Some(rest) = line.strip_prefix("Inst ") else {
            continue;
        };
        match apt_line(rest) {
            // A new package with no old version is not an update.
            Some((_, None, _)) => {}
            Some((name, Some(_), is_security)) => {
                total += 1;
                if is_security {
                    security.insert(name.to_string());
                }
            }
            None => unparsed += 1,
        }
    }
    finish(UpdateTool::Apt, Some(total), security, None, unparsed)
}

/// `<name> [<old>] (<new> <origins> [<arch>])[ ...]`: the name, the old
/// version, and whether an origin is a security suite.
fn apt_line(rest: &str) -> Option<(&str, Option<&str>, bool)> {
    let (name, rest) = rest.split_once(' ')?;
    if !package_name(name) {
        return None;
    }
    let (old, rest) = match rest.strip_prefix('[') {
        Some(after) => {
            let (old, rest) = after.split_once("] ")?;
            (Some(old), rest)
        }
        None => (None, rest),
    };
    let inner = rest.strip_prefix('(')?;
    let (inner, _) = inner.split_once(')')?;
    let (_new_version, origins) = inner.split_once(' ')?;
    let origins = match origins.rsplit_once(" [") {
        Some((origins, _arch)) => origins,
        None => origins,
    };
    let is_security = origins.split(", ").any(|origin| {
        origin
            .rsplit_once('/')
            .is_some_and(|(_, suite)| suite.ends_with("-security"))
    });
    Some((name, old, is_security))
}

/// One entry of dnf5's JSON list.
#[derive(Deserialize)]
struct Advisory {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    nevra: String,
}

fn dnf5_json(output: &str) -> PendingUpdates {
    let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(output.trim()) else {
        return finish(UpdateTool::Dnf5, None, BTreeSet::new(), None, 1);
    };
    let mut packages = BTreeSet::new();
    let mut advisories = BTreeSet::new();
    let mut unparsed = 0;
    for entry in entries {
        match serde_json::from_value::<Advisory>(entry) {
            Ok(advisory) if advisory.kind == "security" => match rpm_name(&advisory.nevra) {
                Some(name) => {
                    packages.insert(name.to_string());
                    advisories.insert(advisory.name);
                }
                None => unparsed += 1,
            },
            Ok(_) => {}
            Err(_) => unparsed += 1,
        }
    }
    let count = Some(advisories.len());
    finish(UpdateTool::Dnf5, None, packages, count, unparsed)
}

fn dnf_text(tool: UpdateTool, output: &str) -> PendingUpdates {
    let mut packages = BTreeSet::new();
    let mut advisories = BTreeSet::new();
    let mut unparsed = 0;
    for line in output.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let entry = match words.as_slice() {
            [] => continue,
            ["Name", "Type", ..] => continue,
            // dnf 4: `<advisory> <severity>/Sec. <nevra>`.
            [advisory, kind, nevra] if kind.ends_with("Sec.") => Some((*advisory, *nevra)),
            // dnf5 table: `<advisory> security <severity> <nevra> <date>
            // <time>`.
            [advisory, "security", _severity, nevra, ..] => Some((*advisory, *nevra)),
            _ => None,
        };
        match entry.and_then(|(advisory, nevra)| Some((advisory, rpm_name(nevra)?))) {
            Some((advisory, name)) => {
                packages.insert(name.to_string());
                advisories.insert(advisory.to_string());
            }
            None => unparsed += 1,
        }
    }
    let count = Some(advisories.len());
    finish(tool, None, packages, count, unparsed)
}

/// The name of `name-[epoch:]version-release.arch`.
fn rpm_name(nevra: &str) -> Option<&str> {
    let (without_arch, _arch) = nevra.rsplit_once('.')?;
    let (rest, _release) = without_arch.rsplit_once('-')?;
    let (name, _version) = rest.rsplit_once('-')?;
    package_name(name).then_some(name)
}

/// A Debian or RPM package name: letters, digits and `+-._:` (`:` for an
/// apt architecture suffix such as `libc6:i386`).
fn package_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PACKAGE_BYTES
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-._:".contains(&b))
}

fn finish(
    tool: UpdateTool,
    total: Option<usize>,
    packages: BTreeSet<String>,
    advisories: Option<usize>,
    unparsed: usize,
) -> PendingUpdates {
    PendingUpdates {
        tool,
        total,
        security: packages.len(),
        packages: packages.into_iter().take(MAX_PACKAGES).collect(),
        advisories,
        unparsed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APT: &str = include_str!("../../tests/fixtures/security/apt-get-simulate.txt");
    const DNF5: &str = include_str!("../../tests/fixtures/security/dnf5-advisory.json");
    const DNF4: &str = include_str!("../../tests/fixtures/security/dnf4-updateinfo.txt");

    #[test]
    fn apt_security_updates_are_those_from_a_security_suite() {
        let updates = PendingUpdates::parse(UpdateTool::Apt, APT);
        assert_eq!(updates.total, Some(5));
        assert_eq!(updates.security, 4);
        assert_eq!(
            updates.packages,
            ["curl", "libcurl4t64", "linux-image-generic", "openssl"]
        );
        assert_eq!(updates.unparsed, 0);
        let debian = "Inst libssl3 [3.0.15-1~deb12u1] (3.0.17-1~deb12u2 \
                      Debian-Security:12/stable-security [amd64])\nInst broken\n";
        let updates = PendingUpdates::parse(UpdateTool::Apt, debian);
        assert_eq!(updates.packages, ["libssl3"]);
        assert_eq!(updates.unparsed, 1);
    }

    #[test]
    fn dnf5_json_counts_security_packages_and_advisories() {
        let updates = PendingUpdates::parse(UpdateTool::Dnf5, DNF5);
        assert_eq!(updates.packages, ["curl", "openssl", "openssl-libs"]);
        assert_eq!(updates.advisories, Some(2));
        assert_eq!(updates.total, None);
        let empty = PendingUpdates::parse(UpdateTool::Dnf5, "[]\n");
        assert_eq!((empty.security, empty.unparsed), (0, 0));
        let broken = PendingUpdates::parse(UpdateTool::Dnf5, "[{\"name\":1}");
        assert_eq!(broken.unparsed, 1);
    }

    #[test]
    fn dnf_text_tables_of_both_versions_are_read() {
        let updates = PendingUpdates::parse(UpdateTool::Dnf, DNF4);
        assert_eq!(updates.packages, ["curl", "openssl", "openssl-libs"]);
        assert_eq!(updates.advisories, Some(2));
        assert_eq!(updates.unparsed, 1);
        let table = "Name Type Severity Package Issued\n\
                     FEDORA-2026-1 security Important curl-8.15.0-3.fc45.x86_64 2026-12-01 10:00:00\n";
        let updates = PendingUpdates::parse(UpdateTool::Dnf5, table);
        assert_eq!(updates.packages, ["curl"]);
    }
}
