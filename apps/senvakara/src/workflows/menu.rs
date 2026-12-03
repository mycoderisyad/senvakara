//! The canvas and Outline menu (WF-PROD-14): which items a right click, the Menu key or Shift+F10
//! offers for what it was asked on, and what each item id does. Pure: the items are one table,
//! so a new item (the run actions of a later task) is one entry, and every id resolves to
//! exactly one [`Action`]. An item that cannot be used now stays in the menu with the reason.

use senvakara_app::workflow::{EdgeKind, GROUP_COLORS, MAX_GROUPS};

use super::commands::{command, Command};
use super::groups::{color_name, FULL};

/// What the menu was opened on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// One node, selected alone.
    Node,
    /// A node inside a selection of several: the menu acts on all of them.
    Many,
    Edge(EdgeKind),
    /// A frame, with its palette colour.
    Frame(u8),
    /// The empty canvas.
    Canvas,
}

/// What the items' state depends on besides the target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    /// Something was copied in this app.
    pub clipboard: bool,
    /// Nodes in the workflow.
    pub nodes: usize,
    /// Frames in the workflow.
    pub frames: usize,
    /// Nodes the frame holds, for a frame's menu.
    pub members: usize,
}

/// One row of the menu, as the pop-up draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    /// Why it cannot be used; "" when it can.
    pub reason: String,
    /// The current choice of a set (the frame's colour), shown with a check mark.
    pub checked: bool,
    /// Starts a new block: a line is drawn above it.
    pub divider: bool,
    /// Removes something: drawn in the danger colour.
    pub danger: bool,
}

/// What an item id does: a canvas command (`commands.rs`, the same path as its shortcut) or one
/// of the actions only the menu offers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Command(Command),
    /// Shows the inspector for the selected node.
    Details,
    /// An empty frame where the canvas menu was opened.
    NewFrameHere,
    SelectMembers,
    DeleteFrameAndMembers,
    /// Gives the selected frame this palette colour.
    Color(u8),
    /// Switches the selected order connection to "uses the service of" (true) or "runs after".
    UsesService(bool),
}

/// The action an item id names; None for an id this build does not know.
pub fn action(id: &str) -> Option<Action> {
    if let Some(command) = command(id) {
        return Some(Action::Command(command));
    }
    match id {
        "details" => Some(Action::Details),
        "new-frame-here" => Some(Action::NewFrameHere),
        "select-members" => Some(Action::SelectMembers),
        "delete-frame-and-members" => Some(Action::DeleteFrameAndMembers),
        "edge-service" => Some(Action::UsesService(true)),
        "edge-after" => Some(Action::UsesService(false)),
        _ => id
            .strip_prefix("color-")
            .and_then(|n| n.parse::<u8>().ok())
            .filter(|&n| n < GROUP_COLORS)
            .map(Action::Color),
    }
}

/// Which targets list an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum On {
    Node,
    Many,
    /// Any connection.
    Edge,
    /// A "runs after" connection.
    After,
    /// A "uses the service of" connection.
    Service,
    Frame,
    Canvas,
}

impl On {
    fn takes(self, target: Target) -> bool {
        match (self, target) {
            (On::Node, Target::Node) | (On::Many, Target::Many) => true,
            (On::Edge, Target::Edge(_)) => true,
            (On::After, Target::Edge(kind)) => kind == EdgeKind::After,
            (On::Service, Target::Edge(kind)) => kind == EdgeKind::DependsOn,
            (On::Frame, Target::Frame(_)) | (On::Canvas, Target::Canvas) => true,
            _ => false,
        }
    }
}

/// One row of the table.
struct Entry {
    id: &'static str,
    label: &'static str,
    on: &'static [On],
    divider: bool,
    danger: bool,
    /// Why the item cannot be used now, or None.
    blocked: fn(&Facts) -> Option<&'static str>,
}

const fn entry(id: &'static str, label: &'static str, on: &'static [On]) -> Entry {
    Entry {
        id,
        label,
        on,
        divider: false,
        danger: false,
        blocked: usable,
    }
}

fn usable(_: &Facts) -> Option<&'static str> {
    None
}

impl Entry {
    const fn divider(mut self) -> Entry {
        self.divider = true;
        self
    }

    const fn danger(mut self) -> Entry {
        self.divider = true;
        self.danger = true;
        self
    }

    const fn blocked(mut self, blocked: fn(&Facts) -> Option<&'static str>) -> Entry {
        self.blocked = blocked;
        self
    }
}

fn no_paste(facts: &Facts) -> Option<&'static str> {
    (!facts.clipboard).then_some("Nothing to paste yet: copy nodes first (Ctrl+C).")
}

fn no_nodes(facts: &Facts) -> Option<&'static str> {
    (facts.nodes == 0).then_some("The workflow has no nodes yet.")
}

fn full(facts: &Facts) -> Option<&'static str> {
    (facts.frames >= MAX_GROUPS).then_some(FULL)
}

fn empty_frame(facts: &Facts) -> Option<&'static str> {
    (facts.members == 0).then_some("This frame holds no nodes.")
}

const NODES: &[On] = &[On::Node, On::Many];

/// Every item, in menu order; the colour entries follow, built from the palette.
const ENTRIES: &[Entry] = &[
    entry("details", "Details", &[On::Node]),
    entry("rename", "Rename", &[On::Node, On::Frame]),
    entry("duplicate", "Duplicate", NODES).divider(),
    entry("copy", "Copy", NODES),
    entry("cut", "Cut", NODES),
    entry("frame-selection", "Add to new frame", &[On::Node])
        .divider()
        .blocked(full),
    entry("frame-selection", "Frame selection", &[On::Many])
        .divider()
        .blocked(full),
    entry("delete", "Delete", NODES).danger(),
    entry(
        "edge-service",
        "Change to: uses the service of",
        &[On::After],
    ),
    entry("edge-after", "Change to: runs after", &[On::Service]),
    entry("delete", "Delete connection", &[On::Edge]).danger(),
    entry("select-members", "Select members", &[On::Frame]).blocked(empty_frame),
    entry("paste", "Paste", &[On::Canvas]).blocked(no_paste),
    entry("select-all", "Select all", &[On::Canvas]).blocked(no_nodes),
    entry("auto-layout", "Auto layout", &[On::Canvas]).blocked(no_nodes),
    entry("new-frame-here", "New frame here", &[On::Canvas])
        .divider()
        .blocked(full),
];

/// The frame entries after its colours: removing it, with or without what it holds.
const FRAME_END: &[Entry] = &[
    entry("ungroup", "Ungroup", &[On::Frame]).divider(),
    entry(
        "delete-frame-and-members",
        "Delete frame and members",
        &[On::Frame],
    )
    .danger(),
];

fn row(entry: &Entry, facts: &Facts) -> MenuItem {
    let reason = (entry.blocked)(facts);
    MenuItem {
        id: entry.id.into(),
        label: entry.label.into(),
        enabled: reason.is_none(),
        reason: reason.unwrap_or_default().into(),
        checked: false,
        divider: entry.divider,
        danger: entry.danger,
    }
}

/// The items of the menu opened on `target`, in order.
pub fn items(target: Target, facts: &Facts) -> Vec<MenuItem> {
    let pick = |list: &[Entry]| -> Vec<MenuItem> {
        list.iter()
            .filter(|e| e.on.iter().any(|on| on.takes(target)))
            .map(|e| row(e, facts))
            .collect()
    };
    let mut items = pick(ENTRIES);
    if let Target::Frame(current) = target {
        items.extend((0..GROUP_COLORS).map(|color| MenuItem {
            id: format!("color-{color}"),
            label: format!("Colour: {}", color_name(color)),
            enabled: true,
            reason: String::new(),
            checked: color == current,
            divider: color == 0,
            danger: false,
        }));
        items.extend(pick(FRAME_END));
    }
    items
}

#[cfg(test)]
mod tests;
