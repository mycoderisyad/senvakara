//! Turns a module test case (`tools/module-test/cases/<category>/<id>.json`)
//! into the exact files the app would put on a host for that module, so the
//! container harness in `tools/module-test/` runs what ships, not a copy.
//!
//! ```text
//! cargo run -p senvakara-workflow --example module_case -- list
//! cargo run -p senvakara-workflow --example module_case -- emit-all <cases-dir> <out-dir>
//! ```
//!
//! `list` prints every bundled module with its scripts and other files as
//! JSON. `emit-all` checks every case (unknown keys, settings through
//! `check_params` and the graph rules through `validate`) and fails on the
//! first bad one; then it writes, per case, `<out>/<module id>/` with the
//! script texts, the health batch, the secret block and `meta.env`, plus
//! `<out>/app/` with the launchers copied out of the app's sources and
//! `<out>/missing.txt` naming host modules that have no case.
//!
//! Script heads are assembled with the crate's own `preamble`,
//! `without_secrets`, `session_exports`, `source_exports`, `probe_head`,
//! `batch_script` and `secret_block`. The few app-side details that are not
//! public (run folder layout, guard unit names) are mirrored below with a
//! comment naming the app code.

mod app;
mod case;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use senvakara_workflow::{
    batch_script, preamble, probe_head, secret_block, secret_refs, session_exports, shell_quote,
    without_secrets, Catalog, Executor, Module, Session, AFTER_APPLY_WAIT_SECS,
};
use serde_json::{json, Value};

use case::{checked_node, need_id, read_case, script_text, source_head, Case, SYSTEMS};

/// Runs emitted per case: a guarded module needs a fresh guard unit for its
/// first apply (rolled back by the timer), the apply after that, and the
/// idempotence apply.
const RUNS: usize = 3;
const NODE_ID: &str = "node-1";
const HOST_NODE: &str = "host-1";
const SOURCE_NODE: &str = "source-1";

/// Where things live on the test host; the runner creates the same user.
struct Layout {
    user: String,
    run_id: String,
}

impl Layout {
    /// Mirrors `wfrun/remote.rs` `prepare`: `<home>/.cache/senvakara/run-<id>`.
    fn run_dir(&self) -> String {
        format!("/home/{}/.cache/senvakara/run-{}", self.user, self.run_id)
    }

    /// Mirrors `wfrun/remote.rs` `upload_module_files`: `<run dir>/<node>-files`.
    fn module_dir(&self) -> String {
        format!("{}/{NODE_ID}-files", self.run_dir())
    }

    /// Mirrors `wfrun/guard.rs` `unit_name` and `guard_dir`.
    fn guard_unit(&self, n: usize) -> String {
        let id: String = self
            .run_id
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .take(20)
            .collect();
        format!("sv-guard-{id}-{n}")
    }

    fn session(&self) -> Session {
        Session {
            user: self.user.clone(),
            port: 22,
            key_login: true,
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("list") => list(),
        Some("emit-all") if args.len() == 3 => emit_all(&args[1], &args[2]),
        _ => Err("usage: module_case list | emit-all <cases-dir> <out-dir>".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("module_case: {message}");
            ExitCode::FAILURE
        }
    }
}

fn catalog() -> Result<Catalog, String> {
    Catalog::bundled().map_err(|e| format!("the bundled catalog does not load: {e}"))
}

/// Whether a module runs scripts on an SSH host and so needs a test case.
fn runs_on_host(module: &Module) -> bool {
    module.manifest.executor == Executor::SshScript
}

fn all_modules(catalog: &Catalog) -> Vec<&Module> {
    catalog.by_category().into_values().flatten().collect()
}

fn list() -> Result<(), String> {
    let catalog = catalog()?;
    let modules: Vec<Value> = all_modules(&catalog)
        .into_iter()
        .map(|m| {
            json!({
                "id": m.manifest.id,
                "path": m.path,
                "version": m.manifest.version,
                "executor": format!("{:?}", m.manifest.executor),
                "host_scripts": runs_on_host(m),
                "scripts": m.files.keys().filter(|f| f.ends_with(".sh")).collect::<Vec<_>>(),
                "extra_files": m.extra_files().map(|(name, _)| name).collect::<Vec<_>>(),
                "guarded": m.manifest.guard.is_some(),
                "user_scripts": m.manifest.user_scripts,
            })
        })
        .collect();
    let text = serde_json::to_string_pretty(&modules).map_err(|e| e.to_string())?;
    println!("{text}");
    Ok(())
}

fn emit_all(cases_dir: &str, out_dir: &str) -> Result<(), String> {
    // `tools/module-test/run.sh` creates this user.
    let layout = Layout {
        user: "svtest".into(),
        run_id: "harness".into(),
    };
    let catalog = catalog()?;
    let out = PathBuf::from(out_dir);
    let mut files = Vec::new();
    case_files(Path::new(cases_dir), &mut files)?;
    files.sort();
    let mut seen: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut cases = Vec::new();
    for path in &files {
        let case = read_case(path, &catalog)?;
        if let Some(first) = seen.insert(case.module.clone(), path.clone()) {
            return Err(format!(
                "{} and {} both test {}",
                first.display(),
                path.display(),
                case.module
            ));
        }
        cases.push((path, case));
    }
    for (path, case) in &cases {
        for need in &case.needs {
            if !seen.contains_key(&need_id(need)) {
                return Err(format!(
                    "{}: needs {need}, which has no case of its own",
                    path.display()
                ));
            }
        }
    }
    std::fs::create_dir_all(&out).map_err(|e| format!("create {out_dir}: {e}"))?;
    clear_cases(&out)?;
    app::write_app_scripts(&out.join("app"))?;
    for (path, case) in &cases {
        let module = catalog.get(&case.module).expect("checked in read_case");
        emit(
            path,
            case,
            module,
            &catalog,
            &layout,
            &out.join(&case.module),
        )
        .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let missing: Vec<&str> = all_modules(&catalog)
        .into_iter()
        .filter(|m| runs_on_host(m) && !seen.contains_key(&m.manifest.id))
        .map(|m| m.manifest.id.as_str())
        .collect();
    let mut text = missing.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    write(&out.join("missing.txt"), &text)?;
    eprintln!(
        "module_case: {} cases written to {out_dir}; {} host modules without a case",
        cases.len(),
        missing.len()
    );
    Ok(())
}

/// Removes what an earlier emit wrote (case folders hold `meta.env`), so a
/// case that is gone does not run from a stale folder. Nothing else is
/// touched, in case `out` is not a folder of ours.
fn clear_cases(out: &Path) -> Result<(), String> {
    let entries = std::fs::read_dir(out).map_err(|e| format!("read {}: {e}", out.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.join("meta.env").is_file() {
            std::fs::remove_dir_all(&path).map_err(|e| format!("clear {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn case_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            case_files(&path, out)?;
        } else if path.extension().is_some_and(|x| x == "json") {
            out.push(path);
        }
    }
    Ok(())
}

fn emit(
    path: &Path,
    case: &Case,
    module: &Module,
    catalog: &Catalog,
    layout: &Layout,
    out: &Path,
) -> Result<(), String> {
    let node = checked_node(case, module, catalog)?;
    if out.exists() {
        std::fs::remove_dir_all(out).map_err(|e| format!("clear {}: {e}", out.display()))?;
    }
    std::fs::create_dir_all(out.join("files")).map_err(|e| e.to_string())?;

    // As `wfrun/remote.rs` `run_node` and `wfrun/remove.rs` build the head.
    let settings = preamble(&without_secrets(&node.params), &BTreeMap::new())?;
    let source = source_head(case, module, catalog)?;
    let extra: Vec<(&str, &str)> = module.extra_files().collect();
    let module_dir = if extra.is_empty() {
        String::new()
    } else {
        format!(
            "export SV_MODULE_DIR={}\n",
            shell_quote(&layout.module_dir())
        )
    };
    let session = layout.session();
    let guarded = module.manifest.guard.is_some();
    for run in 1..=RUNS {
        let unit = guarded.then(|| layout.guard_unit(run));
        let guard_dir = unit
            .as_ref()
            .map(|u| format!("/var/lib/senvakara/guard/{u}"));
        let head = format!(
            "{settings}{source}{}{module_dir}",
            session_exports(&session, guard_dir.as_deref())
        );
        let dir = out.join(format!("run{run}"));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for file in ["key.sh", "check.sh", "apply.sh", "rollback.sh"] {
            if let Some(body) = script_text(case, module, file) {
                write(&dir.join(file), &format!("{head}{body}"))?;
            }
        }
    }
    let remove_head = format!(
        "{settings}{source}{}{module_dir}",
        session_exports(&session, None)
    );
    if let Some(body) = script_text(case, module, "remove.sh") {
        write(&out.join("remove.sh"), &format!("{remove_head}{body}"))?;
    }
    // As `wfrun/health.rs` `health_after` sends one probe to `bash -s`.
    if let Some(body) = script_text(case, module, "health.sh") {
        for (name, wait) in [
            ("health-0.stdin", 0),
            ("health-after.stdin", AFTER_APPLY_WAIT_SECS),
        ] {
            let head = probe_head(&node.params, wait);
            write(&out.join(name), &batch_script(&[(&head, body)], wait))?;
        }
    }
    for (name, text) in &extra {
        write(&out.join("files").join(name), text)?;
    }

    // As `wfrun/secrets.rs` `resolve`: references resolved to the case's values.
    let refs = secret_refs(&node.params);
    let nonce = nonce();
    if !refs.is_empty() {
        let values: Vec<(String, String)> = refs
            .iter()
            .map(|(name, _)| (name.clone(), case.secrets[name].clone()))
            .collect();
        write(&out.join("secrets.stdin"), &secret_block(&values, &nonce)?)?;
        let mut plain = String::new();
        for (_, value) in &values {
            plain.push_str(value);
            plain.push('\n');
        }
        write(&out.join("secrets.values"), &plain)?;
    }

    let words = |items: &[String]| shell_quote(&items.join(" "));
    let supported: Vec<String> = SYSTEMS
        .iter()
        .filter(|(id, v)| module.manifest.supports_os(id, v))
        .map(|(id, v)| format!("{id}:{v}"))
        .collect();
    let scripts: Vec<String> = ["key", "check", "apply", "health", "remove", "rollback"]
        .iter()
        .filter(|s| script_text(case, module, &format!("{s}.sh")).is_some())
        .map(|s| s.to_string())
        .collect();
    let needs: Vec<String> = case.needs.iter().map(|n| need_id(n)).collect();
    let mut meta = String::new();
    let mut set = |key: &str, value: String| {
        let _ = writeln!(meta, "{key}={value}");
    };
    set("MODULE", shell_quote(&case.module));
    set("VERSION", module.manifest.version.to_string());
    set(
        "CASE_FILE",
        shell_quote(&path.display().to_string().replace('\\', "/")),
    );
    set("NEEDS_ROOT", u8::from(node.needs_root).to_string());
    set("TIMEOUT", module.manifest.timeout_secs.to_string());
    set("MONITOR", u8::from(module.is_monitor()).to_string());
    set("GUARDED", u8::from(guarded).to_string());
    if guarded {
        for run in 1..=RUNS {
            set(&format!("GUARD_UNIT_{run}"), layout.guard_unit(run));
        }
    }
    set("SCRIPTS", words(&scripts));
    let extra_names: Vec<String> = extra.iter().map(|(n, _)| n.to_string()).collect();
    set("EXTRA_FILES", words(&extra_names));
    set("RUN_DIR", shell_quote(&layout.run_dir()));
    let module_dir_path = if extra.is_empty() {
        String::new()
    } else {
        layout.module_dir()
    };
    set("MODULE_DIR", shell_quote(&module_dir_path));
    set("NODE_ID", NODE_ID.into());
    set("HAS_SECRETS", u8::from(!refs.is_empty()).to_string());
    set("NONCE", shell_quote(&nonce));
    set("SUPPORTED", words(&supported));
    set("SKIP", shell_quote(case.skip.as_deref().unwrap_or("")));
    set("SKIP_ON", words(&case.skip_on));
    set("SKIP_STEPS", words(&case.skip_steps));
    set(
        "EXPECT_HEALTH",
        shell_quote(case.expect_health.as_deref().unwrap_or("")),
    );
    set("EXPECT_CHECK", case.expect_check.to_string());
    set("NEEDS", words(&needs));
    set("NOTES", shell_quote(&case.notes));
    write(&out.join("meta.env"), &meta)
}

/// A fresh marker token for the secret block, like the app's UUID.
fn nonce() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("h-{nanos:x}-{:x}", std::process::id())
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("write {}: {e}", path.display()))
}
