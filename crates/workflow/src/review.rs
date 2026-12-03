//! Scripts that came in through an import (ADR-040, WF-PROD-17). A node
//! whose `unreviewed` set is not empty sends none of its scripts anywhere:
//! a run or a Remove of its workflow is refused, and its health is not
//! checked, until the user has marked every such file as reviewed. The rule
//! lives here so the app and the UI decide it the same way.

use crate::graph::{Node, Workflow};
use crate::Catalog;

/// The health detail of a node left out of a check for this reason.
pub const NOT_REVIEWED_DETAIL: &str = "Not checked: its scripts are not reviewed yet";

/// Nodes named in [`review_first`] before the rest are counted.
const NAMED: usize = 3;

/// Whether `node` still has a script from an imported file that the user
/// has not marked as reviewed. Only a node's own override scripts can be
/// marked, so a node without any is never held back.
pub fn awaits_review(node: &Node) -> bool {
    !node.unreviewed.is_empty()
}

/// The nodes of `wf` that hold back every script of theirs, in graph order.
pub fn unreviewed_nodes(wf: &Workflow) -> Vec<&Node> {
    wf.nodes.iter().filter(|n| awaits_review(n)).collect()
}

/// Why a run of a workflow with `nodes` unreviewed is refused, naming up to
/// three of them by title (the module's name when untitled); `None` when
/// `nodes` is empty.
pub fn review_first(nodes: &[&Node], catalog: &Catalog) -> Option<String> {
    if nodes.is_empty() {
        return None;
    }
    let mut names: Vec<String> = nodes
        .iter()
        .take(NAMED)
        .map(|n| title(n, catalog))
        .collect();
    let rest = nodes.len().saturating_sub(NAMED);
    if rest > 0 {
        names.push(format!("{rest} more"));
    }
    let list = match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, head)) => format!("{} and {last}", head.join(", ")),
        None => String::new(),
    };
    Some(format!(
        "Review the custom scripts of {list} first: they came from an imported file."
    ))
}

fn title(node: &Node, catalog: &Catalog) -> String {
    if !node.title.trim().is_empty() {
        return node.title.trim().to_string();
    }
    catalog
        .get(&node.module)
        .map_or_else(|| node.module.clone(), |m| m.manifest.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, title: &str, unreviewed: &[&str]) -> Node {
        let mut n = Node {
            id: id.into(),
            module: "automation.custom_script".into(),
            title: title.into(),
            ..Default::default()
        };
        for file in unreviewed {
            n.scripts.insert((*file).into(), "echo hi".into());
            n.unreviewed.insert((*file).into());
        }
        n
    }

    fn graph(nodes: Vec<Node>) -> Workflow {
        Workflow {
            nodes,
            ..Workflow::default()
        }
    }

    #[test]
    fn only_nodes_with_a_marked_script_are_held_back() {
        let mut edited = node("b", "Edited", &[]);
        edited.scripts.insert("apply.sh".into(), "echo mine".into());
        let wf = graph(vec![
            node("a", "Seed", &["apply.sh"]),
            edited,
            node("c", "Plain", &[]),
            node("d", "Check", &["check.sh", "apply.sh"]),
        ]);
        let ids: Vec<&str> = unreviewed_nodes(&wf)
            .iter()
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "d"]);
        assert!(unreviewed_nodes(&Workflow::default()).is_empty());
    }

    #[test]
    fn a_normal_workflow_has_nothing_to_refuse() {
        let catalog = Catalog::bundled().unwrap();
        let wf = graph(vec![node("a", "Seed", &[]), node("b", "", &[])]);
        assert!(unreviewed_nodes(&wf).is_empty());
        assert_eq!(review_first(&unreviewed_nodes(&wf), &catalog), None);
    }

    #[test]
    fn the_sentence_names_up_to_three_nodes_then_counts_the_rest() {
        let catalog = Catalog::bundled().unwrap();
        let all: Vec<Node> = ["One", "Two", "Three", "Four", "Five"]
            .iter()
            .map(|t| node(t, t, &["apply.sh"]))
            .collect();
        let say = |n: usize| {
            let wf = graph(all[..n].to_vec());
            review_first(&unreviewed_nodes(&wf), &catalog).unwrap()
        };
        assert_eq!(
            say(1),
            "Review the custom scripts of One first: they came from an imported file."
        );
        assert_eq!(
            say(2),
            "Review the custom scripts of One and Two first: they came from an imported file."
        );
        assert_eq!(
            say(3),
            "Review the custom scripts of One, Two and Three first: they came from an imported file."
        );
        assert_eq!(
            say(4),
            "Review the custom scripts of One, Two, Three and 1 more first: they came from an imported file."
        );
        assert_eq!(
            say(5),
            "Review the custom scripts of One, Two, Three and 2 more first: they came from an imported file."
        );
    }

    #[test]
    fn an_untitled_node_is_named_after_its_module() {
        let catalog = Catalog::bundled().unwrap();
        let wf = graph(vec![node("a", "  ", &["apply.sh"])]);
        let name = &catalog
            .get("automation.custom_script")
            .unwrap()
            .manifest
            .name;
        let text = review_first(&unreviewed_nodes(&wf), &catalog).unwrap();
        assert!(text.contains(&format!("of {name} first")), "{text}");
    }
}
