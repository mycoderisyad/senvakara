//! Script variants per package manager (ADR-035): next to `<base>.sh` a
//! module may ship `<base>.apt.sh` or `<base>.dnf.sh`. [`resolve_script`]
//! decides which text runs on a host, and the catalog refuses a module that
//! names a dnf-family system but would send it a Debian-only script.

use crate::facts::PackageManager;
use crate::module::{Module, SCRIPT_FILES};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `os` ids of the dnf family (ADR-035).
pub const DNF_FAMILY: [&str; 5] = ["fedora", "rhel", "rocky", "almalinux", "centos"];
/// Commands only a Debian-family system has; a base script that calls one
/// needs a dnf variant before the module may list a dnf-family system.
pub const DEBIAN_TOOLS: [&str; 7] = [
    "apt",
    "apt-get",
    "apt-cache",
    "apt-key",
    "dpkg",
    "dpkg-query",
    "ufw",
];

/// Which file of a script ran: the base file or a package manager's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Variant {
    Base,
    Apt,
    Dnf,
}

impl Variant {
    /// The stored name (`workflow_steps.script_variant`); the same as the
    /// JSON form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Apt => "apt",
            Self::Dnf => "dnf",
        }
    }

    /// The variant a host with `pkg` looks for; `None` for a package
    /// manager that has no variants.
    pub fn of(pkg: PackageManager) -> Option<Self> {
        match pkg {
            PackageManager::Apt => Some(Self::Apt),
            PackageManager::Dnf => Some(Self::Dnf),
            _ => None,
        }
    }
}

/// Where a script's text comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptSource {
    /// The module's own file.
    Bundled,
    /// The node's edit.
    Override,
}

impl ScriptSource {
    /// The stored name (`workflow_steps.script_source`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bundled => "bundled",
            Self::Override => "override",
        }
    }
}

/// The script that runs for one base file on one host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedScript {
    /// The file that runs, such as `apply.sh` or `apply.dnf.sh`.
    pub file: String,
    pub variant: Variant,
    pub source: ScriptSource,
    pub text: String,
    /// Set when the node's edit of the base file is passed over on this
    /// host, as one sentence.
    pub warning: Option<String>,
}

impl ResolvedScript {
    /// The base file this one stands for (`apply.sh` for `apply.dnf.sh`).
    pub fn base(&self) -> &'static str {
        split_script_name(&self.file).map_or("", |(base, _)| base)
    }
}

/// `apply.sh` with `Dnf` → `apply.dnf.sh`; `Base` gives `base` back.
pub fn variant_file(base: &str, variant: Variant) -> String {
    match variant {
        Variant::Base => base.to_string(),
        v => format!("{}.{}.sh", base.trim_end_matches(".sh"), v.as_str()),
    }
}

/// The base file and variant a script file name stands for, or `None` when
/// it is not a script a module or node may carry.
pub fn split_script_name(name: &str) -> Option<(&'static str, Variant)> {
    if let Some(base) = SCRIPT_FILES.iter().find(|f| **f == name) {
        return Some((base, Variant::Base));
    }
    let stem = name.strip_suffix(".sh")?;
    let (base, pm) = stem.rsplit_once('.')?;
    let variant = match pm {
        "apt" => Variant::Apt,
        "dnf" => Variant::Dnf,
        _ => return None,
    };
    let base = SCRIPT_FILES
        .iter()
        .find(|f| f.strip_suffix(".sh") == Some(base))?;
    Some((base, variant))
}

/// Whether `name` is a script file a module may ship or a node may edit:
/// one of [`SCRIPT_FILES`] or its `.apt.sh` / `.dnf.sh` variant.
pub fn valid_script_name(name: &str) -> bool {
    split_script_name(name).is_some()
}

/// The script to run for `base` (`apply.sh`, ...) of a node of `module` on
/// a host whose package manager is `pkg`, with the node's edits in
/// `overrides`. In this order: the node's edit of the variant file, the
/// bundled variant file, the node's edit of the base file (only when the
/// module ships no variant for that package manager), the bundled base
/// file. `None` when none of them exists; an edit holding only blanks
/// counts as no edit.
pub fn resolve_script(
    module: &Module,
    overrides: &BTreeMap<String, String>,
    base: &str,
    pkg: Option<PackageManager>,
) -> Option<ResolvedScript> {
    let edit = |file: &str| overrides.get(file).filter(|s| !s.trim().is_empty());
    let found = |file: String, variant, source, text: &String| ResolvedScript {
        file,
        variant,
        source,
        text: text.clone(),
        warning: None,
    };
    if let Some(variant) = pkg.and_then(Variant::of) {
        let file = variant_file(base, variant);
        if let Some(text) = edit(&file) {
            return Some(found(file, variant, ScriptSource::Override, text));
        }
        if let Some(text) = module.files.get(&file) {
            let warning = edit(base).map(|_| {
                format!(
                    "Your edit of {base} was made for the other package manager and is not used on this host, which runs the bundled {file}."
                )
            });
            return Some(ResolvedScript {
                warning,
                ..found(file, variant, ScriptSource::Bundled, text)
            });
        }
    }
    if let Some(text) = edit(base) {
        return Some(found(
            base.to_string(),
            Variant::Base,
            ScriptSource::Override,
            text,
        ));
    }
    module
        .files
        .get(base)
        .map(|text| found(base.to_string(), Variant::Base, ScriptSource::Bundled, text))
}

/// The Debian-only commands ([`DEBIAN_TOOLS`]) a script calls, in order of
/// first use. Comment and message (`echo`, `printf`) lines are skipped.
pub fn debian_tools(text: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('#') || line.starts_with("echo ") || line.starts_with("printf ") {
            continue;
        }
        let words = line.split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ';' | '&' | '|' | '(' | ')' | '`' | '$' | '{' | '}' | '"' | '\''
                )
        });
        for word in words {
            if let Some(tool) = DEBIAN_TOOLS.iter().find(|t| **t == word) {
                if !out.contains(tool) {
                    out.push(*tool);
                }
            }
        }
    }
    out
}

/// Whether the module's `os` list names a dnf-family system.
pub fn lists_dnf_family(os: &[String]) -> bool {
    os.iter().any(|entry| {
        let id = entry.split_once(">=").map_or(entry.as_str(), |(id, _)| id);
        DNF_FAMILY.contains(&id.trim())
    })
}

/// Base scripts of a module that lists a dnf-family system and calls a
/// Debian-only command without shipping a dnf variant, as
/// `(file, commands)`.
pub fn missing_dnf_variants(
    os: &[String],
    files: &BTreeMap<String, String>,
) -> Vec<(String, Vec<&'static str>)> {
    if !lists_dnf_family(os) {
        return Vec::new();
    }
    SCRIPT_FILES
        .iter()
        .filter_map(|base| {
            let text = files.get(*base)?;
            let tools = debian_tools(text);
            let has_variant = files.contains_key(&variant_file(base, Variant::Dnf));
            (!tools.is_empty() && !has_variant).then(|| (base.to_string(), tools))
        })
        .collect()
}

/// Variant files of a module: each needs its base file, and a module that
/// lists a dnf-family system needs a dnf variant of every base script that
/// calls a Debian-only command.
pub(crate) fn check_variants(
    id: &str,
    os: &[String],
    files: &BTreeMap<String, String>,
) -> Result<(), String> {
    for name in files.keys().filter(|n| n.ends_with(".sh")) {
        match split_script_name(name) {
            None => return Err(format!("module {id}: unexpected script {name}")),
            Some((base, Variant::Apt | Variant::Dnf)) if !files.contains_key(base) => {
                return Err(format!("module {id}: {name} has no {base} next to it"))
            }
            Some(_) => {}
        }
    }
    if let Some((file, tools)) = missing_dnf_variants(os, files).first() {
        return Err(format!(
            "module {id}: it lists a dnf-family system but {file} calls {} and there is no {}",
            tools.join(", "),
            variant_file(file, Variant::Dnf)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
