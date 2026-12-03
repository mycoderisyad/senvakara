//! What is selected on the canvas: nodes, one connection or one group. Pure, so every rule is
//! unit-tested without a window: what a click does with Ctrl or Shift held, a marquee, and
//! selecting a connection (WF-PROD-11).

/// What a press on a card asks of the drag that may follow.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Press {
    /// The selected cards are lifted, so a drag moves them all.
    pub lift: bool,
    /// A release without a move selects the pressed card alone: it was pressed, unmodified,
    /// inside a selection of several.
    pub collapse: bool,
}

/// How a marquee changes the selection, from the keys held on release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sweep {
    /// The marquee's nodes become the selection.
    Replace,
    /// Shift: they are added.
    Add,
    /// Ctrl: each one is toggled.
    Toggle,
}

impl Sweep {
    /// Ctrl wins over Shift, as on a click.
    pub fn of(ctrl: bool, shift: bool) -> Sweep {
        if ctrl {
            Sweep::Toggle
        } else if shift {
            Sweep::Add
        } else {
            Sweep::Replace
        }
    }
}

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

    /// Drops the selected connection when `exists` says it is no longer in the graph (after an
    /// undo); its ends may still be there.
    pub fn retain_edge(&mut self, exists: impl Fn(&str, &str) -> bool) {
        if self
            .edge
            .as_ref()
            .is_some_and(|(from, to)| !exists(from, to))
        {
            self.edge = None;
        }
    }

    /// A card was pressed with Ctrl (`toggle`) or Shift (`add`) held, or neither. Ctrl toggles
    /// the card; Shift adds it; a plain press on an unselected card selects it alone, and on a
    /// selected one keeps the selection so the drag moves every selected card. A connection or
    /// group selected before is dropped first: nodes are selected on their own.
    pub fn press(&mut self, id: &str, toggle: bool, add: bool) -> Press {
        if self.edge.is_some() || self.group.is_some() {
            self.clear();
        }
        if toggle {
            self.toggle(id);
            return Press {
                lift: self.contains(id),
                collapse: false,
            };
        }
        if add {
            self.add(id);
            return Press {
                lift: true,
                collapse: false,
            };
        }
        if !self.contains(id) {
            self.only(id);
        }
        Press {
            lift: true,
            collapse: self.nodes.len() > 1,
        }
    }

    /// Applies a marquee that touched `ids`.
    pub fn sweep<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>, how: Sweep) {
        if how != Sweep::Replace && (self.edge.is_some() || self.group.is_some()) {
            self.clear();
        }
        match how {
            Sweep::Replace => self.replace(ids),
            Sweep::Add => ids.into_iter().for_each(|id| self.add(id)),
            Sweep::Toggle => ids.into_iter().for_each(|id| self.toggle(id)),
        }
    }
}

// A group is a frame on the canvas (WF-PROD-16); it is selected on its own.
impl Selection {
    /// Selects this group and nothing else.
    pub fn select_group(&mut self, id: &str) {
        self.clear();
        self.group = Some(id.to_string());
    }

    pub fn group(&self) -> Option<&str> {
        self.group.as_deref()
    }

    /// Drops the selected group when `exists` says it is no longer in the graph (after an
    /// ungroup or an undo).
    pub fn retain_group(&mut self, exists: impl Fn(&str) -> bool) {
        if self.group.as_deref().is_some_and(|g| !exists(g)) {
            self.group = None;
        }
    }
}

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

    pub fn edge(&self) -> Option<(&str, &str)> {
        self.edge.as_ref().map(|(f, t)| (f.as_str(), t.as_str()))
    }
}

#[cfg(test)]
mod tests;
