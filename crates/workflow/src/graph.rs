//! The graph a user draws on the Workflows canvas, as stored in
//! `workflows.graph_json`. Positions are world units; the canvas scales them.

use crate::module::MAX_TIMEOUT_SECS;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

/// Version of the stored graph format. Bump it with a migration when a
/// stored field changes meaning. Version 2 (ADR-040) added edge `when`, the
/// per-node run settings, groups and the safe node id rule; `load_graph`
/// migrates version 1.
pub const GRAPH_VERSION: u32 = 2;
pub const MAX_NODES: usize = 500;
pub const MAX_EDGES: usize = 2000;
pub const MAX_NODE_ID_LEN: usize = 64;
pub const MAX_TITLE_LEN: usize = 120;
pub const MAX_GROUPS: usize = 100;
/// Number of colours in the group palette; a group stores an index below it.
pub const GROUP_COLORS: u8 = 8;
/// Allowed range of [`Node::timeout_secs`].
pub const TIMEOUT_SECS: RangeInclusive<u32> = 10..=MAX_TIMEOUT_SECS;
/// Allowed range of [`Retry::max`].
pub const RETRY_MAX: RangeInclusive<u8> = 1..=3;
/// Allowed range of [`Retry::backoff_secs`].
pub const RETRY_BACKOFF_SECS: RangeInclusive<u16> = 1..=600;
const MAX_INPUT_NAME_LEN: usize = 32;

fn graph_version() -> u32 {
    GRAPH_VERSION
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workflow {
    #[serde(default = "graph_version")]
    pub version: u32,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub viewport: Viewport,
    /// Frames drawn behind nodes. Which nodes a frame holds is not stored:
    /// see [`group_of`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
}

impl Default for Workflow {
    fn default() -> Self {
        Self {
            version: GRAPH_VERSION,
            nodes: Vec::new(),
            edges: Vec::new(),
            permissions: Permissions::default(),
            viewport: Viewport::default(),
            groups: Vec::new(),
        }
    }
}

impl Workflow {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }
}

/// One node: an instance of a catalog module with its own settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    /// Catalog module id, for example `host.ssh` or `android.install_apk`.
    pub module: String,
    /// Title shown on the card; empty means the module name.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    #[serde(default)]
    pub params: BTreeMap<String, serde_json::Value>,
    /// Which real machine or phone an anchor node stands for. Only anchor
    /// modules (hosts, this PC, Android devices) have one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<Binding>,
    /// Script files the user edited, by file name (`apply.sh`). The bundled
    /// file is used for every file not listed here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scripts: BTreeMap<String, String>,
    /// Seconds after which a run gives up on this node; the module's own
    /// limit applies when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u32>,
    /// Opt-in retry after a failed run of the script (ADR-036).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<Retry>,
    /// A failure of this node counts as success for the connections that
    /// wait for it, so the run goes on.
    #[serde(default, skip_serializing_if = "is_false")]
    pub continue_on_error: bool,
    /// Values taken from earlier nodes: input name to `<node id>.<key>`. The
    /// node named must run before this one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, String>,
    /// Script file names that came in through an import and that the user
    /// has not accepted yet. A subset of the keys of [`Node::scripts`].
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub unreviewed: BTreeSet<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// How often and how soon a failed node is tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retry {
    /// Retries after the first run, 1 to 3.
    pub max: u8,
    /// Seconds to wait before each retry, 1 to 600.
    pub backoff_secs: u16,
}

/// The machine an anchor node points at. Ids refer to the Hosts and Devices
/// features; the graph never copies addresses or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Binding {
    /// A host registered in Hosts, reached over SSH.
    Host { host_id: String },
    /// The PC Senvakara runs on.
    LocalPc,
    /// An Android device through one concrete route (ADR-018).
    Device { route_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    /// When the connection lets `to` run. Only order connections use it.
    #[serde(default, skip_serializing_if = "When::is_default")]
    pub when: When,
}

/// The outcome of `from` that lets `to` run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// `from` succeeded.
    #[default]
    Success,
    /// `from` failed.
    Failure,
    /// Whatever happened to `from`, even when it was skipped.
    Always,
}

impl When {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    /// `from` (an action) runs on `to` (an anchor).
    Target,
    /// `from` runs before `to`.
    After,
    /// `to` uses the service `from` provides: `from` runs first, and its
    /// health shows on `to`.
    DependsOn,
}

impl EdgeKind {
    /// Whether the edge orders two actions.
    pub fn orders(self) -> bool {
        matches!(self, Self::After | Self::DependsOn)
    }
}

/// What a workflow may do, granted explicitly by the user (SECURITY §6,
/// generalised from the recipe permissions of FLOW-04).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    /// Run module scripts as root through `sudo`.
    #[serde(default)]
    pub root: bool,
    /// Run commands the user typed (custom scripts, device shell).
    #[serde(default)]
    pub shell: bool,
    /// Install or remove apps and packages.
    #[serde(default)]
    pub install: bool,
    /// Change firewall, SSH or network settings.
    #[serde(default)]
    pub network: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    #[serde(default = "one")]
    pub zoom: f32,
}

fn one() -> f32 {
    1.0
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
        }
    }
}

/// A frame on the canvas that gathers nodes visually.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub title: String,
    /// Index into the palette, below [`GROUP_COLORS`].
    pub color: u8,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Group {
    /// Whether the point lies inside the frame (left and top edges count,
    /// right and bottom do not).
    fn holds(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

/// The group a node belongs to: the smallest one that contains the centre of
/// the node, or the first of equal size. `width` and `height` are the node
/// card size in world units, which the canvas owns.
pub fn group_of<'a>(wf: &'a Workflow, node: &Node, width: f32, height: f32) -> Option<&'a Group> {
    let cx = node.x + width / 2.0;
    let cy = node.y + height / 2.0;
    let mut best: Option<&Group> = None;
    for group in wf.groups.iter().filter(|g| g.holds(cx, cy)) {
        if best.is_none_or(|b| group.w * group.h < b.w * b.h) {
            best = Some(group);
        }
    }
    best
}

/// Whether `id` may name a node or a group: 1 to 64 letters, digits, `-`
/// or `_`. Node ids end up in log file names, so no path character passes.
pub fn valid_id(id: &str) -> bool {
    (1..=MAX_NODE_ID_LEN).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether `name` may name a node input: a lowercase letter, then up to 31
/// lowercase letters, digits or `_`.
pub fn valid_input_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && name.len() <= MAX_INPUT_NAME_LEN
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: &str, x: f32, y: f32, w: f32, h: f32) -> Group {
        Group {
            id: id.into(),
            title: String::new(),
            color: 0,
            x,
            y,
            w,
            h,
        }
    }

    fn at(x: f32, y: f32) -> Node {
        Node {
            id: "n".into(),
            x,
            y,
            ..Node::default()
        }
    }

    fn order(from: &str, to: &str, when: When) -> Edge {
        Edge {
            from: from.into(),
            to: to.into(),
            kind: EdgeKind::After,
            when,
        }
    }

    #[test]
    fn a_node_belongs_to_the_smallest_group_around_its_centre() {
        let wf = Workflow {
            groups: vec![
                frame("big", 0.0, 0.0, 1000.0, 1000.0),
                frame("small", 100.0, 100.0, 300.0, 200.0),
                frame("far", 600.0, 600.0, 50.0, 50.0),
            ],
            ..Workflow::default()
        };
        // Centre (210, 142) is inside both big and small.
        let inner = group_of(&wf, &at(100.0, 100.0), 220.0, 84.0);
        assert_eq!(inner.map(|g| g.id.as_str()), Some("small"));
        // Centre (610, 142) is inside big only.
        let outer = group_of(&wf, &at(500.0, 100.0), 220.0, 84.0);
        assert_eq!(outer.map(|g| g.id.as_str()), Some("big"));
        // Centre far outside every frame.
        assert!(group_of(&wf, &at(5000.0, 5000.0), 220.0, 84.0).is_none());
    }

    #[test]
    fn only_the_centre_decides_not_the_corner() {
        let wf = Workflow {
            groups: vec![frame("g", 0.0, 0.0, 100.0, 100.0)],
            ..Workflow::default()
        };
        // The top-left corner is inside, the centre (150, 62) is outside.
        assert!(group_of(&wf, &at(40.0, 20.0), 220.0, 84.0).is_none());
        // The top-left corner is outside, the centre (60, 22) is inside.
        assert!(group_of(&wf, &at(-50.0, -20.0), 220.0, 84.0).is_some());
    }

    #[test]
    fn equal_groups_resolve_to_the_first_one() {
        let wf = Workflow {
            groups: vec![
                frame("a", 0.0, 0.0, 400.0, 400.0),
                frame("b", 0.0, 0.0, 400.0, 400.0),
            ],
            ..Workflow::default()
        };
        let found = group_of(&wf, &at(10.0, 10.0), 220.0, 84.0);
        assert_eq!(found.map(|g| g.id.as_str()), Some("a"));
    }

    #[test]
    fn ids_and_input_names_follow_their_rules() {
        assert!(valid_id("n1"));
        assert!(valid_id("Deploy-App_2"));
        assert!(valid_id(&"a".repeat(64)));
        assert!(!valid_id(""));
        assert!(!valid_id(&"a".repeat(65)));
        assert!(!valid_id("../x"));
        assert!(!valid_id("a b"));
        assert!(!valid_id("a.b"));
        assert!(!valid_id("naïve"));
        assert!(valid_input_name("db_url2"));
        assert!(valid_input_name(&format!("a{}", "b".repeat(31))));
        assert!(!valid_input_name(&"a".repeat(33)));
        assert!(!valid_input_name("2fast"));
        assert!(!valid_input_name("Upper"));
        assert!(!valid_input_name(""));
    }

    #[test]
    fn a_graph_without_v2_features_serialises_without_new_keys() {
        let wf = Workflow {
            nodes: vec![at(1.0, 2.0)],
            edges: vec![order("a", "b", When::default())],
            ..Workflow::default()
        };
        let text = serde_json::to_string(&wf).unwrap();
        for key in [
            "when",
            "groups",
            "timeout_secs",
            "retry",
            "continue_on_error",
            "inputs",
            "unreviewed",
        ] {
            assert!(!text.contains(key), "{key} leaked into {text}");
        }
        let back: Workflow = serde_json::from_str(&text).unwrap();
        assert_eq!(back, wf);
    }

    #[test]
    fn the_new_fields_round_trip() {
        let mut node = at(0.0, 0.0);
        node.timeout_secs = Some(90);
        node.retry = Some(Retry {
            max: 2,
            backoff_secs: 30,
        });
        node.continue_on_error = true;
        node.inputs.insert("db".into(), "a.url".into());
        node.unreviewed.insert("apply.sh".into());
        let wf = Workflow {
            nodes: vec![node],
            edges: vec![order("a", "b", When::Failure)],
            groups: vec![frame("g", 0.0, 0.0, 10.0, 10.0)],
            ..Workflow::default()
        };
        let text = serde_json::to_string(&wf).unwrap();
        assert!(text.contains(r#""when":"failure""#), "{text}");
        let back: Workflow = serde_json::from_str(&text).unwrap();
        assert_eq!(back, wf);
    }
}
