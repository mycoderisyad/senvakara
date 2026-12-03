//! What is selected on the canvas: nodes, one connection or one group. Pure, so every rule is
//! unit-tested without a window. Today the canvas selects one node at a time (`only`, `clear`,
//! `single`); marquee, Ctrl-click and edge selection (WF-PROD-11) build on the rest.

/// The selection of the open workflow. Nodes keep the order they were selected in, without
/// duplicates.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Selection {
    nodes: Vec<String>,
    /// A connection, as (from, to) node ids.
    edge: Option<(String, String)>,
    group: Option<String>,
}

impl Selection {
    /// Selects this node and nothing else.
    pub fn only(&mut self, id: &str) {
        self.clear();
        self.nodes.push(id.to_string());
    }

    /// Selects nothing.
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.edge = None;
        self.group = None;
    }

    /// Nothing at all is selected: no node, connection or group.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.edge.is_none() && self.group.is_none()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.nodes.iter().any(|n| n == id)
    }

    /// The selected nodes, in the order they were selected.
    pub fn nodes(&self) -> &[String] {
        &self.nodes
    }

    /// The one selected node, when exactly one node and nothing else is selected: the node the
    /// inspector shows.
    pub fn single(&self) -> Option<&str> {
        match self.nodes.as_slice() {
            [id] if self.edge.is_none() && self.group.is_none() => Some(id),
            _ => None,
        }
    }

    /// Drops what no longer exists, after a delete: nodes for which `exists` is false, and the
    /// connection when either end is gone. A group is kept; its ids are not node ids.
    pub fn retain(&mut self, exists: impl Fn(&str) -> bool) {
        self.nodes.retain(|n| exists(n));
        if self
            .edge
            .as_ref()
            .is_some_and(|(from, to)| !exists(from) || !exists(to))
        {
            self.edge = None;
        }
    }
}

// Used by marquee, Ctrl-click, multi-drag and edge selection (WF-PROD-11); until then only the
// tests call these.
#[allow(dead_code)]
impl Selection {
    /// Adds a node to the selection; what else is selected stays.
    pub fn add(&mut self, id: &str) {
        if !self.contains(id) {
            self.nodes.push(id.to_string());
        }
    }

    /// Adds a node that is not selected, removes one that is (Ctrl-click).
    pub fn toggle(&mut self, id: &str) {
        if self.contains(id) {
            self.nodes.retain(|n| n != id);
        } else {
            self.nodes.push(id.to_string());
        }
    }

    /// Selects exactly these nodes (a marquee), in their order, each once.
    pub fn replace<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        self.clear();
        for id in ids {
            self.add(id);
        }
    }

    /// Selects this connection and nothing else.
    pub fn select_edge(&mut self, from: &str, to: &str) {
        self.clear();
        self.edge = Some((from.to_string(), to.to_string()));
    }

    /// Selects this group and nothing else.
    pub fn select_group(&mut self, id: &str) {
        self.clear();
        self.group = Some(id.to_string());
    }

    pub fn edge(&self) -> Option<(&str, &str)> {
        self.edge.as_ref().map(|(f, t)| (f.as_str(), t.as_str()))
    }

    pub fn group(&self) -> Option<&str> {
        self.group.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes(s: &Selection) -> Vec<&str> {
        s.nodes().iter().map(String::as_str).collect()
    }

    #[test]
    fn nothing_is_selected_at_first() {
        let s = Selection::default();
        assert!(s.is_empty() && nodes(&s).is_empty());
        assert_eq!((s.single(), s.edge(), s.group()), (None, None, None));
    }

    #[test]
    fn a_selection_is_empty_only_without_nodes_connection_or_group() {
        let mut s = Selection::default();
        s.only("a");
        assert!(!s.is_empty());
        s.select_edge("a", "b");
        assert!(!s.is_empty());
        s.select_group("g");
        assert!(!s.is_empty());
        s.clear();
        assert!(s.is_empty());
    }

    #[test]
    fn only_selects_one_node_and_drops_everything_else() {
        let mut s = Selection::default();
        s.replace(["a", "b"]);
        s.only("c");
        assert_eq!(nodes(&s), ["c"]);
        s.select_edge("a", "b");
        s.only("a");
        assert_eq!((s.single(), s.edge()), (Some("a"), None));
        s.select_group("g");
        s.only("a");
        assert_eq!(s.group(), None);
    }

    #[test]
    fn clear_selects_nothing() {
        let mut s = Selection::default();
        s.only("a");
        s.clear();
        assert_eq!(s, Selection::default());
        s.select_edge("a", "b");
        s.clear();
        assert_eq!(s, Selection::default());
    }

    #[test]
    fn contains_answers_for_nodes_only() {
        let mut s = Selection::default();
        s.only("a");
        assert!(s.contains("a") && !s.contains("b"));
        s.select_edge("a", "b");
        assert!(!s.contains("a"));
    }

    #[test]
    fn single_is_only_for_one_node_with_nothing_else() {
        let mut s = Selection::default();
        s.only("a");
        assert_eq!(s.single(), Some("a"));
        s.add("b");
        assert_eq!(s.single(), None);
        s.select_edge("a", "b");
        assert_eq!(s.single(), None);
        s.select_group("g");
        assert_eq!(s.single(), None);
        // A node beside a selected connection is not a single node either.
        s.select_edge("a", "b");
        s.add("a");
        assert_eq!(s.single(), None);
    }

    #[test]
    fn add_keeps_the_order_and_never_doubles_a_node() {
        let mut s = Selection::default();
        s.add("b");
        s.add("a");
        s.add("b");
        assert_eq!(nodes(&s), ["b", "a"]);
        // What else was selected stays.
        s.select_edge("x", "y");
        s.add("a");
        assert_eq!(s.edge(), Some(("x", "y")));
    }

    #[test]
    fn toggle_adds_a_node_and_removes_it_again() {
        let mut s = Selection::default();
        s.only("a");
        s.toggle("b");
        assert_eq!(nodes(&s), ["a", "b"]);
        s.toggle("a");
        assert_eq!(nodes(&s), ["b"]);
        assert_eq!(s.single(), Some("b"));
        s.toggle("b");
        assert!(nodes(&s).is_empty());
    }

    #[test]
    fn replace_selects_exactly_the_given_nodes_once_each() {
        let mut s = Selection::default();
        s.select_edge("x", "y");
        s.replace(["c", "a", "c"]);
        assert_eq!(nodes(&s), ["c", "a"]);
        assert_eq!(s.edge(), None);
        s.replace([]);
        assert_eq!(s, Selection::default());
    }

    #[test]
    fn selecting_an_edge_or_a_group_drops_the_nodes() {
        let mut s = Selection::default();
        s.replace(["a", "b"]);
        s.select_edge("a", "b");
        assert!(nodes(&s).is_empty());
        assert_eq!(s.edge(), Some(("a", "b")));
        s.select_group("g");
        assert_eq!((s.edge(), s.group()), (None, Some("g")));
    }

    #[test]
    fn retain_drops_deleted_nodes_and_a_connection_that_lost_an_end() {
        let mut s = Selection::default();
        s.replace(["a", "b", "c"]);
        s.retain(|id| id != "b");
        assert_eq!(nodes(&s), ["a", "c"]);

        s.select_edge("a", "b");
        s.retain(|id| id != "b");
        assert_eq!(s.edge(), None);

        s.select_edge("a", "c");
        s.retain(|id| id != "b");
        assert_eq!(s.edge(), Some(("a", "c")));

        // A group is not made of node ids, so a node delete keeps it.
        s.select_group("g");
        s.retain(|_| false);
        assert_eq!(s.group(), Some("g"));
    }
}
