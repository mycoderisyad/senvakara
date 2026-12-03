//! The rules graph version 2 added (ADR-036, ADR-040): when-conditions on
//! order connections, per-node timeout, retry and inputs, unreviewed
//! scripts, and groups. They look at the graph alone, never at the catalog.

use super::Problem;
use crate::graph::{
    valid_id, valid_input_name, Edge, EdgeKind, Group, Node, When, Workflow, GROUP_COLORS,
    MAX_GROUPS, MAX_TITLE_LEN, RETRY_BACKOFF_SECS, RETRY_MAX, TIMEOUT_SECS,
};
use crate::outputs::input_source;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Every version 2 problem of the workflow.
pub(super) fn check(wf: &Workflow) -> Vec<Problem> {
    let mut problems = Vec::new();
    check_groups(&wf.groups, &mut problems);
    let upstream = Upstream::new(wf);
    for node in &wf.nodes {
        check_node(wf, node, &upstream, &mut problems);
    }
    for edge in &wf.edges {
        check_edge(edge, &mut problems);
    }
    problems
}

fn check_edge(edge: &Edge, problems: &mut Vec<Problem>) {
    if edge.kind == EdgeKind::Target && edge.when != When::Success {
        problems.push(Problem::on(
            &edge.from,
            "a \"runs on\" connection has no success or failure condition",
        ));
    }
}

fn check_node(wf: &Workflow, node: &Node, upstream: &Upstream, problems: &mut Vec<Problem>) {
    let mut bad = |message: String| problems.push(Problem::on(&node.id, message));
    if let Some(secs) = node.timeout_secs {
        if !TIMEOUT_SECS.contains(&secs) {
            bad(format!(
                "the timeout must be between {} seconds and 3 hours",
                TIMEOUT_SECS.start()
            ));
        }
    }
    if let Some(retry) = node.retry {
        if !RETRY_MAX.contains(&retry.max) {
            bad("retry at most 1 to 3 times".into());
        }
        if !RETRY_BACKOFF_SECS.contains(&retry.backoff_secs) {
            bad("wait 1 to 600 seconds between retries".into());
        }
    }
    for (name, source) in &node.inputs {
        if let Some(message) = input_problem(wf, upstream, &node.id, name, source) {
            bad(message);
        }
    }
    // A mark that names nothing any more holds nothing back and is dropped
    // when the graph is loaded (amended 2026-12-04); only a mark that can
    // never name anything is wrong.
    for mark in &node.unreviewed {
        let well_formed = match crate::review::Mark::parse(mark) {
            crate::review::Mark::Script(file) => crate::variant::valid_script_name(file),
            crate::review::Mark::Param(name) => crate::module::valid_ident(name),
        };
        if !well_formed {
            bad(format!(
                "{mark} is marked unreviewed but is neither a script nor a setting"
            ));
        }
    }
}

/// What is wrong with one input `name` set to `source` (`<node id>.<key>`).
fn input_problem(
    wf: &Workflow,
    upstream: &Upstream,
    node: &str,
    name: &str,
    source: &str,
) -> Option<String> {
    if !valid_input_name(name) {
        return Some(format!(
            "input name \"{name}\" must start with a lowercase letter and use only lowercase letters, digits and _ (up to 32)"
        ));
    }
    // The key follows the `SV_OUT` rule, so an input can only name a value a
    // node is able to print.
    let Some((from, _)) = input_source(source) else {
        return Some(format!(
            "input {name} must read \"<node>.<value>\" from an earlier node"
        ));
    };
    if wf.node(from).is_none() {
        return Some(format!(
            "input {name} reads from {from}, which is not a node"
        ));
    }
    if !upstream.of(node).contains(from) {
        return Some(format!(
            "input {name} reads from {from}, which does not run before this node; connect {from} before it"
        ));
    }
    None
}

fn check_groups(groups: &[Group], problems: &mut Vec<Problem>) {
    let mut graph = |message: String| problems.push(Problem::graph(message));
    if groups.len() > MAX_GROUPS {
        graph(format!("a workflow holds at most {MAX_GROUPS} groups"));
    }
    let mut seen = BTreeSet::new();
    for group in groups {
        let label = &group.id;
        if !valid_id(label) {
            graph("a group has an empty, overlong or unsafe id".into());
            continue;
        }
        if !seen.insert(label.as_str()) {
            graph(format!("two groups share the id {label}"));
        }
        if group.title.chars().count() > MAX_TITLE_LEN {
            graph(format!("the title of group {label} is too long"));
        }
        if group.color >= GROUP_COLORS {
            graph(format!(
                "group {label} uses a colour that is not in the palette"
            ));
        }
        let numbers = [group.x, group.y, group.w, group.h];
        if numbers.iter().any(|n| !n.is_finite()) {
            graph(format!(
                "group {label} has a position or size that is not a number"
            ));
        } else if group.w <= 0.0 || group.h <= 0.0 {
            graph(format!(
                "group {label} needs a width and a height above zero"
            ));
        }
    }
}

/// The nodes that run before each node through order connections.
struct Upstream<'a> {
    preds: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Upstream<'a> {
    fn new(wf: &'a Workflow) -> Self {
        let mut preds: HashMap<&str, Vec<&str>> = HashMap::new();
        for e in wf.edges.iter().filter(|e| e.kind.orders()) {
            preds.entry(&e.to).or_default().push(&e.from);
        }
        Self { preds }
    }

    /// Every node that runs before `node`, directly or not.
    fn of(&self, node: &str) -> HashSet<&'a str> {
        let mut seen = HashSet::new();
        let mut todo = vec![node];
        while let Some(cur) = todo.pop() {
            for &p in self.preds.get(cur).into_iter().flatten() {
                if seen.insert(p) {
                    todo.push(p);
                }
            }
        }
        seen
    }
}

#[cfg(test)]
mod tests;
