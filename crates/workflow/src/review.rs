//! Scripts and commands that came in through an import (ADR-040,
//! WF-PROD-17). A node with a pending mark in its `unreviewed` set sends
//! none of its scripts anywhere: a run or a Remove of its workflow is
//! refused, and its health is not checked, until the user has marked every
//! such file or setting as reviewed. The rule lives here so the app and the
//! UI decide it the same way.
//!
//! Amended 2026-12-04: a mark names a script file (`apply.sh`) or, with the
//! [`PARAM_MARK`] prefix, a setting whose value runs as a command
//! (`executes = true`, such as `param:command`). Script names end in `.sh`
//! and never hold a colon, so the two never collide, and an older graph
//! with script marks only reads as before.

use crate::graph::{Node, Workflow};
use crate::Catalog;

/// The health detail of a node left out of a check for this reason.
pub const NOT_REVIEWED_DETAIL: &str =
    "Not checked: its imported scripts or commands are not reviewed yet";

/// The prefix of a mark that names a setting rather than a script file.
pub const PARAM_MARK: &str = "param:";

/// Nodes named in [`review_first`] before the rest are counted.
const NAMED: usize = 3;

/// The mark of setting `name`: `param:<name>`.
pub fn param_mark(name: &str) -> String {
    format!("{PARAM_MARK}{name}")
}

/// What one mark of a node names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark<'a> {
    Script(&'a str),
    Param(&'a str),
}

impl<'a> Mark<'a> {
    pub fn parse(mark: &'a str) -> Self {
        match mark.strip_prefix(PARAM_MARK) {
            Some(name) => Self::Param(name),
            None => Self::Script(mark),
        }
    }
}

/// Whether `mark` still names something that would run: a script override
/// with text in it, or a setting holding a value. A mark that names nothing
/// holds nothing back (the bundled script runs, or no command is set).
pub fn mark_is_live(node: &Node, mark: &str) -> bool {
    match Mark::parse(mark) {
        Mark::Script(file) => node.scripts.get(file).is_some_and(|s| !s.trim().is_empty()),
        Mark::Param(name) => node.params.get(name).is_some_and(|v| match v {
            serde_json::Value::String(s) => !s.trim().is_empty(),
            serde_json::Value::Null => false,
            _ => true,
        }),
    }
}

/// The marks of `node` that still hold it back, in name order.
pub fn pending_marks(node: &Node) -> impl Iterator<Item = Mark<'_>> {
    node.unreviewed
        .iter()
        .filter(|m| mark_is_live(node, m))
        .map(|m| Mark::parse(m))
}

/// Drops the marks of every node that name nothing any more (a script put
/// back to the bundled one, a command cleared); see [`mark_is_live`].
pub fn drop_dead_marks(wf: &mut Workflow) {
    for node in &mut wf.nodes {
        let dead: Vec<String> = node
            .unreviewed
            .iter()
            .filter(|m| !mark_is_live(node, m))
            .cloned()
            .collect();
        for mark in dead {
            node.unreviewed.remove(&mark);
        }
    }
}

/// Whether `node` still has a script or a command from an imported file
/// that the user has not marked as reviewed. Only a node's own override
/// scripts and its settings that run as commands can be marked, so a node
/// without any is never held back.
pub fn awaits_review(node: &Node) -> bool {
    pending_marks(node).next().is_some()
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
    let commands = nodes
        .iter()
        .any(|n| pending_marks(n).any(|m| matches!(m, Mark::Param(_))));
    let what = if commands {
        "custom scripts and commands"
    } else {
        "custom scripts"
    };
    Some(format!(
        "Review the {what} of {list} first: they came from an imported file."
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
    fn a_marked_command_holds_its_node_back_while_it_holds_a_value() {
        let catalog = Catalog::bundled().unwrap();
        let mut n = node("a", "Deploy", &[]);
        n.module = "deployment.github_deploy".into();
        n.params
            .insert("command".into(), serde_json::json!("make install"));
        n.unreviewed.insert(param_mark("command"));
        assert!(awaits_review(&n));
        assert_eq!(
            pending_marks(&n).collect::<Vec<_>>(),
            [Mark::Param("command")]
        );
        let text = review_first(&[&n], &catalog).unwrap();
        assert_eq!(
            text,
            "Review the custom scripts and commands of Deploy first: they came from an imported file."
        );
        // A setting named like a script never collides with a script mark.
        assert_eq!(Mark::parse("param:apply.sh"), Mark::Param("apply.sh"));
        assert_eq!(Mark::parse("apply.sh"), Mark::Script("apply.sh"));
        // Cleared, the command runs nothing, so nothing waits.
        n.params.insert("command".into(), serde_json::json!("  "));
        assert!(!awaits_review(&n));
    }

    #[test]
    fn marks_that_name_nothing_are_dropped_and_hold_nothing_back() {
        let mut n = node("a", "Seed", &["apply.sh", "check.sh"]);
        n.scripts.remove("check.sh");
        n.unreviewed.insert(param_mark("command"));
        let mut wf = graph(vec![n]);
        assert_eq!(unreviewed_nodes(&wf).len(), 1);
        drop_dead_marks(&mut wf);
        let left: Vec<&str> = wf.nodes[0].unreviewed.iter().map(String::as_str).collect();
        assert_eq!(left, ["apply.sh"]);
        wf.nodes[0].scripts.insert("apply.sh".into(), "\n".into());
        assert!(unreviewed_nodes(&wf).is_empty());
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
