//! Visual Workflow Builder model (plan WF, ADR-028/029): the graph a user
//! draws on the Workflows canvas, the bundled module catalog, parameter
//! checks with safe script preambles, and run plans.
//!
//! Pure: no I/O, no SSH, no database. `crates/app` runs plans; storage keeps
//! the graph as JSON.

mod catalog;
mod export;
mod graph;
mod health;
mod history;
mod layout;
mod legacy;
mod load;
mod module;
mod params;
mod plan;
mod posture;
mod retry;
mod review;
mod schedule;
mod secrets;
mod session;
mod source;
mod template;
mod upstream;
mod validate;

pub use catalog::Catalog;
pub use export::{
    export as export_workflow, import as import_workflow, ImportError, Imported, FORMAT_VERSION,
    MAX_IMPORT_BYTES,
};
pub use graph::{
    group_of, valid_id, valid_input_name, Binding, Edge, EdgeKind, Group, Node, Permissions, Retry,
    Viewport, When, Workflow, GRAPH_VERSION, GROUP_COLORS, MAX_EDGES, MAX_GROUPS, MAX_NODES,
    RETRY_BACKOFF_SECS, RETRY_MAX, TIMEOUT_SECS,
};
pub use health::{
    batch_script, parse_batch, parse_result, probe_head, probes, Health, HealthState, Probe,
    AFTER_APPLY_WAIT_SECS, PROBE_SECS,
};
pub use history::{History, MAX_HISTORY_STEPS};
pub use layout::{auto_layout, Placed, LAYOUT_GAP_X, LAYOUT_GAP_Y, LAYOUT_LANE_GAP};
pub use legacy::{from_recipe, RecipeStepIn};
pub use load::{load_graph, load_graph_str, LoadError};
pub use module::{
    parse_os_release, BindKind, Category, Executor, Guard, Manifest, Module, ParamKind, ParamSpec,
    Permission, GUARD_SECS, MAX_SCRIPT_LEN, SCRIPT_FILES,
};
pub use params::{check_params, preamble, shell_quote, valid_package, ParamValue};
pub use plan::{plan, Plan};
pub use posture::{control_info, Control, ControlInfo, Posture, Status, CONTROLS, POSTURE_SCRIPT};
pub use retry::{retry_allowed, FailureKind, RetryFacts};
pub use review::{awaits_review, review_first, unreviewed_nodes, NOT_REVIEWED_DETAIL};
pub use schedule::{Decision, RunMode, Scheduler, SkipReason, StepOutcome};
pub use secrets::{secret_block, secret_refs, without_secrets};
pub use session::{session_exports, Session};
pub use source::{parse_deploy_key, source_exports};
pub use template::{
    add_vps_baseline, instantiate, templates, TemplateError, TemplateInfo, VPS_BASELINE,
};
pub use upstream::{upstream_edge_down, upstream_issues, Upstream};
pub use validate::{validate, CheckedNode, Problem};
