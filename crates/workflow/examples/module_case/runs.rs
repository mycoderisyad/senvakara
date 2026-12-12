//! What a case adds for a module that installs a binary the app ships
//! (`monitoring.agent`, MON-IMPL-39): files uploaded next to the module's
//! own, further check and apply runs with other settings, and paths that
//! remove must leave in place.
//!
//! - `uploads`: file name in the module folder -> `env:VAR` (a file the
//!   runner names, such as the agent built in CI) or `fixture:<file>` (in
//!   `tools/module-test/fixtures/`). `run.sh` uploads them like the
//!   module's own files, mode 0600, and skips the case when `VAR` is unset.
//! - A string setting `@sha256:<upload>` or `@version:<upload>` becomes, in
//!   `run.sh`, that file's SHA-256 or what `<file> version` prints, the
//!   values the app fills in from the hash compiled into it.
//! - `runs`: named runs `before` the first check or `after_health`, each
//!   with its own settings, files placed as root first (`replace`), and the
//!   exit statuses of check, apply and a second check; `unchanged` compares
//!   a snapshot before and after.
//! - `remove_keeps`: paths that must still exist after remove.sh and that
//!   its output must name.

use std::collections::BTreeMap;
use std::path::Path;

use senvakara_workflow::{preamble, session_exports, without_secrets, Catalog, Module};
use serde::Deserialize;
use serde_json::Value;

use crate::case::{checked_node_with, script_text, Case};
use crate::{write, Heads, Layout, System};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum When {
    Before,
    AfterHealth,
}

/// One further run of check (and apply) with other settings.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtraRun {
    name: String,
    when: When,
    /// Settings that differ from the case's.
    #[serde(default)]
    params: BTreeMap<String, Value>,
    /// Absolute host path -> `fixture:<file>`, written as root (0755)
    /// before the run, standing in for what another version left there.
    #[serde(default)]
    replace: BTreeMap<String, String>,
    expect_check: u32,
    /// Exit status of apply.sh; without it apply does not run.
    #[serde(default)]
    expect_apply: Option<u32>,
    /// Exit status of check.sh after the apply.
    #[serde(default)]
    expect_recheck: Option<u32>,
    /// The run must leave packages, units and files as they were.
    #[serde(default)]
    unchanged: bool,
}

fn plain_name(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// A file named by `fixture:<file>` in the folder next to `cases/`.
fn fixture_ok(source: &str, fixtures: &Path) -> bool {
    source
        .strip_prefix("fixture:")
        .is_some_and(|f| plain_name(f.trim_end_matches(".sh"), 64) && fixtures.join(f).is_file())
}

/// The checks `read_case` adds for these keys; `fixtures` is
/// `tools/module-test/fixtures`.
pub(crate) fn check(case: &Case, module: &Module, fixtures: &Path) -> Result<(), String> {
    for (name, source) in &case.uploads {
        if !plain_name(name, 64) || module.files.contains_key(name) {
            return Err(format!("upload {name} is not a plain file name of its own"));
        }
        let env_ok = source.strip_prefix("env:").is_some_and(|v| {
            !v.is_empty() && v.chars().all(|c| c.is_ascii_uppercase() || c == '_')
        });
        if !env_ok && !fixture_ok(source, fixtures) {
            return Err(format!(
                "upload {name}: {source} is not env:<VAR> or fixture:<file> that exists"
            ));
        }
    }
    let placeholders_ok = |params: &BTreeMap<String, Value>| {
        params.values().filter_map(Value::as_str).all(|v| {
            match v
                .strip_prefix("@sha256:")
                .or_else(|| v.strip_prefix("@version:"))
            {
                Some(upload) => case.uploads.contains_key(upload),
                None => !v.starts_with('@'),
            }
        })
    };
    if !placeholders_ok(&case.params) {
        return Err("a @sha256: or @version: setting names no upload".into());
    }
    if !case.runs.is_empty() && module.manifest.guard.is_some() {
        return Err("runs are for modules without a guard".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    for run in &case.runs {
        let problem = |why: &str| Err(format!("run {}: {why}", run.name));
        if !plain_name(&run.name, 24) || run.name.contains('-') || !seen.insert(&run.name) {
            return problem("names are unique, lowercase letters, digits and _");
        }
        if !placeholders_ok(&run.params) {
            return problem("a @sha256: or @version: setting names no upload");
        }
        for (path, source) in &run.replace {
            let path_ok = path.starts_with('/')
                && path[1..]
                    .split('/')
                    .all(|p| plain_name(p.trim_start_matches('.'), 64));
            if !path_ok || !fixture_ok(source, fixtures) {
                return problem("replace maps an absolute path to fixture:<file> that exists");
            }
        }
        let status_ok = |s: u32| [0, 1, 2, 10].contains(&s);
        let all = [Some(run.expect_check), run.expect_apply, run.expect_recheck];
        if !all.into_iter().flatten().all(status_ok) {
            return problem("exit statuses are 0, 1, 2 or 10");
        }
        if run.expect_recheck.is_some() && run.expect_apply.is_none() {
            return problem("expect_recheck needs expect_apply");
        }
    }
    for path in &case.remove_keeps {
        if !path.starts_with('/') || path.contains(char::is_whitespace) || path.contains('\'') {
            return Err(format!("remove_keeps: {path} is not a plain absolute path"));
        }
    }
    Ok(())
}

/// `<dir>/x-<name>/check.sh` and `apply.sh` for every run, with the run's
/// settings in the head the way `emit_system` writes run 1.
pub(crate) fn emit(
    case: &Case,
    module: &Module,
    catalog: &Catalog,
    layout: &Layout,
    heads: &Heads<'_>,
    system: &System<'_>,
    dir: &Path,
) -> Result<(), String> {
    for run in &case.runs {
        let mut params = case.params.clone();
        params.extend(run.params.clone());
        let node = checked_node_with(case, &params, module, catalog)
            .map_err(|e| format!("run {}: {e}", run.name))?;
        let settings = preamble(&without_secrets(&node.params), &BTreeMap::new())?;
        let head = format!(
            "{settings}{}{}{}{}",
            heads.source,
            session_exports(&layout.session(), None),
            system.exports(),
            heads.module_dir
        );
        let out = dir.join(format!("x-{}", run.name));
        std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        for file in ["check.sh", "apply.sh"] {
            if let Some(body) = script_text(case, module, file, system.pkg) {
                write(&out.join(file), &format!("{head}{body}"))?;
            }
        }
    }
    Ok(())
}

/// `meta.env` lines: `UPLOADS`, `REMOVE_KEEPS`, `XRUNS` and per run
/// `XRUN_<name>` (`<when> <check> <apply|-> <recheck|-> <unchanged 0|1>`)
/// and `XREPLACE_<name>` (`<path>=fixture:<file>` words).
pub(crate) fn meta(case: &Case) -> Vec<(String, String)> {
    let words = |items: Vec<String>| items.join(" ");
    let status = |s: Option<u32>| s.map_or("-".to_string(), |s| s.to_string());
    let mut lines = vec![
        (
            "UPLOADS".to_string(),
            words(
                case.uploads
                    .iter()
                    .map(|(n, s)| format!("{n}={s}"))
                    .collect(),
            ),
        ),
        ("REMOVE_KEEPS".to_string(), words(case.remove_keeps.clone())),
        (
            "XRUNS".to_string(),
            words(case.runs.iter().map(|r| r.name.clone()).collect()),
        ),
    ];
    for run in &case.runs {
        let when = match run.when {
            When::Before => "before",
            When::AfterHealth => "after_health",
        };
        lines.push((
            format!("XRUN_{}", run.name),
            format!(
                "{when} {} {} {} {}",
                run.expect_check,
                status(run.expect_apply),
                status(run.expect_recheck),
                u8::from(run.unchanged)
            ),
        ));
        lines.push((
            format!("XREPLACE_{}", run.name),
            words(
                run.replace
                    .iter()
                    .map(|(p, s)| format!("{p}={s}"))
                    .collect(),
            ),
        ));
    }
    lines
}
