//! Visual Workflow Builder model (plan WF, ADR-028/029): the graph a user
//! draws on the Workflows canvas, the bundled module catalog, parameter
//! checks with safe script preambles, and run plans.
//!
//! Pure: no I/O, no SSH, no database. `crates/app` runs plans; storage keeps
//! the graph as JSON.

mod catalog;
mod copy;
mod detail;
mod export;
mod facts;
mod graph;
mod health;
mod history;
mod layout;
mod legacy;
mod load;
mod module;
mod node_state;
mod outputs;
mod params;
mod plan;
mod posture;
mod preflight;
mod redact;
mod retry;
mod review;
mod risk;
mod schedule;
mod secrets;
mod session;
mod source;
mod template;
mod upstream;
mod validate;
mod variant;

pub use catalog::Catalog;
pub use copy::{
    compare_sums, copy_path_problem, host_of_node, parse_sums, COPY_FILES, COPY_HARD_MAX_BYTES,
    COPY_MAX_FILES, SOURCE_INPUT, SUM_SCRIPT,
};
pub use detail::{
    detail_batch, detail_probes, node_host, offered as detail_offered, parse_detail_batch,
    parse_details, root_detail_args, summary as detail_summary, DetailKind, DetailProbe,
    DetailTarget, NodeDetail, DETAIL_SECS, MAX_DETAIL_BYTES, MAX_DETAIL_LINES, ROOT_DETAIL_SCRIPT,
    ROOT_DETAIL_SECS,
};
pub use export::{
    export as export_workflow, import as import_workflow, ImportError, Imported, FORMAT_VERSION,
    MAX_IMPORT_BYTES,
};
pub use facts::{
    host_exports, parse_facts, AdminGroup, Firewall, HostFacts, PackageManager, SeLinux,
    FACTS_SCRIPT, MAX_FACT_LINES, MAX_FACT_VALUE,
};
pub use graph::{
    group_of, valid_id, valid_input_name, Binding, Edge, EdgeKind, Group, Node, Permissions, Retry,
    Viewport, When, Workflow, GRAPH_VERSION, GROUP_COLORS, MAX_EDGES, MAX_GROUPS, MAX_NODES,
    RETRY_BACKOFF_SECS, RETRY_MAX, TIMEOUT_SECS,
};
pub use health::{
    batch_script, parse_batch, parse_result, probe_head, probes, Health, HealthReason, HealthState,
    Probe, AFTER_APPLY_WAIT_SECS, PROBE_SECS,
};
pub use history::{History, MAX_HISTORY_STEPS};
pub use layout::{
    auto_layout, auto_layout_framed, keeps_members, tidy_frame, FrameRect, FramedLayout, Placed,
    LAYOUT_GAP_X, LAYOUT_GAP_Y, LAYOUT_LANE_GAP,
};
pub use legacy::{from_recipe, RecipeStepIn};
pub use load::{load_graph, load_graph_str, LoadError};
pub use module::{
    executed_params, parse_os_release, valid_unit, BindKind, Category, Executor, Guard, IconKey,
    Manifest, Module, ParamKind, ParamSpec, Permission, Service, ServiceKind, APPS_DIR,
    DETAIL_KINDS, GUARD_CONFIRM_SECS, GUARD_SECS, MAX_SCRIPT_LEN, SCRIPT_FILES,
};
pub use node_state::{
    actions_for, derive_state, ActionSpec, CheckVerdict, NodeAction, NodeState,
    SERVICE_TEST_WAIT_SECS,
};
pub use outputs::{
    input_exports, input_source, parse_out_line, valid_output_key, Collected, OutProblem,
    OutputDecl, MAX_OUTPUTS, MAX_OUTPUT_KEY, MAX_OUTPUT_VALUE, OUT_MARK,
};
pub use params::{check_params, preamble, shell_quote, valid_package, ParamValue};
pub use plan::{plan, Plan};
pub use posture::{control_info, Control, ControlInfo, Posture, Status, CONTROLS, POSTURE_SCRIPT};
pub use preflight::{
    host_items, listen_ports, parse_host_facts, problem_items, Level, PreflightFacts,
    PreflightItem, PreflightReport, DISK_BLOCK_MIB, DISK_WARN_MIB, PREFLIGHT_SCRIPT,
};
pub use redact::{redact, safe_cut, secret_forms, MIN_FORM_LEN, MIN_SECRET_CHARS, REDACTED};
pub use retry::{retry_allowed, FailureKind, RetryFacts};
pub use review::{
    awaits_review, drop_dead_marks, mark_is_live, param_mark, pending_marks, review_first,
    unreviewed_nodes, Mark, NOT_REVIEWED_DETAIL, PARAM_MARK,
};
pub use risk::{risk, run_risk, Action, NodeRisk, Risk, RiskNote};
pub use schedule::{covers, Decision, RunMode, Scheduler, SkipReason, StepOutcome};
pub use secrets::{secret_block, secret_refs, without_secrets};
pub use session::{session_exports, Session};
pub use source::{parse_deploy_key, source_exports};
pub use template::{
    add_vps_baseline, instantiate, templates, TemplateError, TemplateInfo, VPS_BASELINE,
};
pub use upstream::{upstream_edge_down, upstream_issues, Upstream};
pub use validate::{validate, CheckedNode, Problem};
pub use variant::{
    debian_tools, lists_dnf_family, missing_dnf_variants, resolve_script, split_script_name,
    valid_script_name, variant_file, ResolvedScript, ScriptSource, Variant, DEBIAN_TOOLS,
    DNF_FAMILY,
};
