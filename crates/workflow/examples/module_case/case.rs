//! A test case file and how it becomes a checked node: the JSON shape, the
//! checks that make a bad case fail loudly, and the one-node workflow that
//! `validate` checks like any graph.

use std::collections::BTreeMap;
use std::path::Path;

use senvakara_workflow::{
    check_params, resolve_script, source_exports, validate, Binding, Catalog, CheckedNode, Edge,
    EdgeKind, Module, Node, PackageManager, ParamKind, Permissions, Workflow,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{runs_on_host, HOST_NODE, NODE_ID, SOURCE_NODE};

/// The systems the harness runs: `<os-release ID>`, `<VERSION_ID>` (the major
/// version for the RHEL family, whose `VERSION_ID` carries a minor) and the
/// package manager the facts probe reports for them.
pub(crate) const SYSTEMS: [(&str, &str, PackageManager); 6] = [
    ("debian", "12", PackageManager::Apt),
    ("debian", "13", PackageManager::Apt),
    ("ubuntu", "22.04", PackageManager::Apt),
    ("ubuntu", "24.04", PackageManager::Apt),
    ("rocky", "9", PackageManager::Dnf),
    ("fedora", "44", PackageManager::Dnf),
];

/// Steps a case may leave out (`skip_steps`), in the order they run.
const STEPS: [&str; 10] = [
    "check",
    "apply",
    "recheck",
    "rollback",
    "reapply",
    "idempotence",
    "health",
    "remove",
    "after_remove",
    "ps_secrets",
];

const HEALTH_STATES: [&str; 6] = [
    "running", "degraded", "stopped", "unknown", "absent", "failed",
];

/// One test case, exactly as the JSON file holds it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Case {
    pub(crate) module: String,
    #[serde(default)]
    pub(crate) params: BTreeMap<String, Value>,
    /// Values of `secret` settings, by setting name. Test values only.
    #[serde(default)]
    pub(crate) secrets: BTreeMap<String, String>,
    /// The node's own script edits (always used by `automation.custom_script`).
    #[serde(default)]
    pub(crate) scripts: BTreeMap<String, String>,
    /// Settings of the source node, for a module with `source` (ADR-032).
    #[serde(default)]
    pub(crate) source: BTreeMap<String, Value>,
    pub(crate) skip: Option<String>,
    #[serde(default)]
    pub(crate) skip_on: Vec<String>,
    #[serde(default)]
    pub(crate) skip_steps: Vec<String>,
    pub(crate) expect_health: Option<String>,
    /// Exit status of `check.sh` on a fresh system: 10, or 0 when a fresh
    /// image already has what the module sets up.
    #[serde(default = "needs_apply")]
    pub(crate) expect_check: u32,
    /// Modules applied first in the same container (`docker` means
    /// `runtime.docker`).
    #[serde(default)]
    pub(crate) needs: Vec<String>,
    pub(crate) notes: String,
    /// Files uploaded next to the module's own (see `runs.rs`).
    #[serde(default)]
    pub(crate) uploads: BTreeMap<String, String>,
    /// Further check and apply runs with other settings (see `runs.rs`).
    #[serde(default)]
    pub(crate) runs: Vec<crate::runs::ExtraRun>,
    /// Paths remove.sh must leave and name (see `runs.rs`).
    #[serde(default)]
    pub(crate) remove_keeps: Vec<String>,
}

fn needs_apply() -> u32 {
    10
}

pub(crate) fn need_id(need: &str) -> String {
    if need == "docker" {
        "runtime.docker".into()
    } else {
        need.into()
    }
}

/// Reads and checks one case file; every problem is a sentence naming it.
pub(crate) fn read_case(path: &Path, catalog: &Catalog) -> Result<Case, String> {
    let shown = path.display();
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {shown}: {e}"))?;
    let case: Case = serde_json::from_str(&text).map_err(|e| format!("{shown}: {e}"))?;
    let module = catalog
        .get(&case.module)
        .ok_or(format!("{shown}: unknown module {}", case.module))?;
    if !runs_on_host(module) {
        return Err(format!(
            "{shown}: {} runs nothing on an SSH host, so it takes no case",
            case.module
        ));
    }
    let (category, name) = case.module.split_once('.').expect("ids are category.name");
    let expected = Path::new(category).join(format!("{name}.json"));
    if !path.ends_with(&expected) {
        return Err(format!(
            "{shown}: the case for {} must be cases/{}",
            case.module,
            expected.display()
        ));
    }
    let problem = |message: String| Err(format!("{shown}: {message}"));
    if case.notes.trim().is_empty() {
        return problem("notes must say in one sentence what the case covers".into());
    }
    if case.skip.as_ref().is_some_and(|s| s.trim().is_empty()) {
        return problem("skip is null or a sentence saying why".into());
    }
    for system in &case.skip_on {
        if !SYSTEMS
            .iter()
            .any(|(id, v, _)| format!("{id}:{v}") == *system)
        {
            return problem(format!("skip_on names an unknown system {system}"));
        }
    }
    for step in &case.skip_steps {
        if !STEPS.contains(&step.as_str()) {
            return problem(format!(
                "skip_steps names an unknown step {step} (steps: {})",
                STEPS.join(", ")
            ));
        }
    }
    if ![0, 10].contains(&case.expect_check) {
        return problem("expect_check is 10 (needs apply) or 0 (already set up)".into());
    }
    let has_health = module.has_health()
        || case
            .scripts
            .get("health.sh")
            .is_some_and(|s| !s.trim().is_empty());
    match &case.expect_health {
        Some(state) if !HEALTH_STATES.contains(&state.as_str()) => {
            return problem(format!("expect_health {state} is not a health state"));
        }
        Some(_) if !has_health => {
            return problem(format!(
                "{} has no health.sh; expect_health must be null",
                case.module
            ));
        }
        None if has_health
            && case.skip.is_none()
            && !case
                .skip_steps
                .iter()
                .any(|s| s == "health" || s == "apply") =>
        {
            return problem("expect_health is required: the module has a health.sh".into());
        }
        _ => {}
    }
    for need in &case.needs {
        let id = need_id(need);
        if id == case.module || catalog.get(&id).is_none_or(|m| !runs_on_host(m)) {
            return problem(format!(
                "needs names {need}, which is not another host module"
            ));
        }
    }
    for name in case.params.keys() {
        if module
            .param(name)
            .is_some_and(|p| p.kind == ParamKind::Secret)
        {
            return problem(format!(
                "{name} is a secret: put its test value under secrets"
            ));
        }
    }
    for name in case.secrets.keys() {
        if module
            .param(name)
            .is_none_or(|p| p.kind != ParamKind::Secret)
        {
            return problem(format!(
                "secrets names {name}, which is not a secret setting"
            ));
        }
    }
    // cases/<category>/<id>.json -> tools/module-test/fixtures
    let fixtures = path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .map(|p| p.join("fixtures"))
        .unwrap_or_default();
    crate::runs::check(&case, module, &fixtures).map_err(|e| format!("{shown}: {e}"))?;
    Ok(case)
}

/// The node's settings as the graph holds them: secrets become references.
fn node_params(case: &Case, given: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    let mut params = given.clone();
    for name in case.secrets.keys() {
        params.insert(name.clone(), Value::String(secret_ref(name)));
    }
    params
}

fn secret_ref(name: &str) -> String {
    format!("secret-harness-{}", name.replace('_', "-"))
}

/// The case as a one-node workflow on one SSH host, checked by the same
/// rules the canvas and a run use.
pub(crate) fn checked_node(
    case: &Case,
    module: &Module,
    catalog: &Catalog,
) -> Result<CheckedNode, String> {
    checked_node_with(case, &case.params, module, catalog)
}

/// [`checked_node`] with other settings than the case's own.
pub(crate) fn checked_node_with(
    case: &Case,
    settings: &BTreeMap<String, Value>,
    module: &Module,
    catalog: &Catalog,
) -> Result<CheckedNode, String> {
    let params = node_params(case, settings);
    let given: BTreeMap<String, Value> = params.clone();
    check_params(&module.manifest.params, &given).map_err(|e| format!("settings: {e}"))?;
    let node = |id: &str, module: &str, params, binding, scripts| Node {
        id: id.into(),
        module: module.into(),
        title: String::new(),
        x: 0.0,
        y: 0.0,
        params,
        binding,
        scripts,
        ..Default::default()
    };
    let mut wf = Workflow {
        permissions: Permissions {
            root: true,
            shell: true,
            install: true,
            network: true,
        },
        ..Workflow::default()
    };
    wf.nodes.push(node(
        HOST_NODE,
        "host.ssh",
        BTreeMap::new(),
        Some(Binding::Host {
            host_id: "harness".into(),
        }),
        BTreeMap::new(),
    ));
    wf.nodes.push(node(
        NODE_ID,
        &case.module,
        params,
        None,
        case.scripts.clone(),
    ));
    wf.edges.push(Edge {
        from: NODE_ID.into(),
        to: HOST_NODE.into(),
        kind: EdgeKind::Target,
        when: Default::default(),
    });
    if let Some(source) = &module.manifest.source {
        wf.nodes.push(node(
            SOURCE_NODE,
            source,
            case.source.clone(),
            None,
            BTreeMap::new(),
        ));
        wf.edges.push(Edge {
            from: SOURCE_NODE.into(),
            to: NODE_ID.into(),
            kind: EdgeKind::DependsOn,
            when: Default::default(),
        });
    } else if !case.source.is_empty() {
        return Err(format!("{} takes no source; drop `source`", case.module));
    }
    let checked = validate(&wf, catalog).map_err(|problems| {
        problems
            .iter()
            .map(|p| p.message.clone())
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    checked
        .into_iter()
        .find(|n| n.id == NODE_ID)
        .ok_or("the node did not pass the graph checks".into())
}

/// `export SV_SOURCE_*` lines; mirrors `wfrun/source.rs` `source_values` and
/// `source_head` (check the source node's settings, leave its secrets out).
pub(crate) fn source_head(
    case: &Case,
    module: &Module,
    catalog: &Catalog,
) -> Result<String, String> {
    let Some(source) = &module.manifest.source else {
        return Ok(String::new());
    };
    let source = catalog.get(source).ok_or("the source module is unknown")?;
    let values = check_params(&source.manifest.params, &case.source)
        .map_err(|e| format!("source settings: {e}"))?;
    source_exports(&values)
}

/// The script text that runs for `file` (`apply.sh`, ...) on a host whose
/// package manager is `pkg`, as the app chooses it: the crate's own
/// [`resolve_script`] (node edit of the variant, bundled variant, node edit of
/// the base file, bundled base file); mirrors `wfrun/remote.rs` `resolve`.
pub(crate) fn script_text(
    case: &Case,
    module: &Module,
    file: &str,
    pkg: PackageManager,
) -> Option<String> {
    resolve_script(module, &case.scripts, file, Some(pkg)).map(|r| r.text)
}
