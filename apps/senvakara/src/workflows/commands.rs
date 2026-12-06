//! The canvas commands (WF-PROD-12). Every shortcut is a `KeyBinding` in
//! `ui/screens/workflows/command-keys.slint` that calls `Workflows.command(id)` with one of the
//! ids below; toolbar buttons and the Outline use the same ids. Pure: the id is turned into a
//! [`Command`] here and `actions.rs` carries it out.

/// How far an arrow key moves the selected cards, in world units; with Shift, [`FAR`].
pub const STEP: f32 = 16.0;
pub const FAR: f32 = 64.0;

/// What a shortcut or a button asks the canvas to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    SelectAll,
    Copy,
    Cut,
    Paste,
    Duplicate,
    Undo,
    Redo,
    Delete,
    /// Cancels the gesture in progress, else clears the selection.
    Escape,
    /// Puts the cursor in the selected node's title field.
    Rename,
    /// Moves the selected cards by this much, in world units.
    Nudge(f32, f32),
    AutoLayout,
    /// Turns the Hand tool on or off: with it, a left drag pans.
    Hand,
    /// Puts the selected nodes in a new frame (WF-PROD-16).
    Group,
    /// Removes the selected frame, or the frames of the selected nodes; the nodes stay.
    Ungroup,
    /// Runs the whole workflow, after its preflight and confirmation (WF-PROD-21).
    Run,
    /// Runs the selected node alone, the same way.
    RunNode,
}

/// The command an id names, or None for an id this build does not know.
pub fn command(id: &str) -> Option<Command> {
    let nudge = |dx: f32, dy: f32| Some(Command::Nudge(dx, dy));
    match id {
        "select-all" => Some(Command::SelectAll),
        "copy" => Some(Command::Copy),
        "cut" => Some(Command::Cut),
        "paste" => Some(Command::Paste),
        "duplicate" => Some(Command::Duplicate),
        "undo" => Some(Command::Undo),
        "redo" => Some(Command::Redo),
        "delete" => Some(Command::Delete),
        "escape" => Some(Command::Escape),
        "rename" => Some(Command::Rename),
        "nudge-left" => nudge(-STEP, 0.0),
        "nudge-right" => nudge(STEP, 0.0),
        "nudge-up" => nudge(0.0, -STEP),
        "nudge-down" => nudge(0.0, STEP),
        "nudge-left-far" => nudge(-FAR, 0.0),
        "nudge-right-far" => nudge(FAR, 0.0),
        "nudge-up-far" => nudge(0.0, -FAR),
        "nudge-down-far" => nudge(0.0, FAR),
        "auto-layout" => Some(Command::AutoLayout),
        "hand" => Some(Command::Hand),
        "frame-selection" => Some(Command::Group),
        "ungroup" => Some(Command::Ungroup),
        "run" => Some(Command::Run),
        "run-node" => Some(Command::RunNode),
        _ => None,
    }
}

/// A zoom command: it moves the view, not the graph, so it is carried out in `canvas.rs` and not
/// by `actions.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomTo {
    /// Every card and frame, centred.
    Fit,
    /// The selected cards or frame, centred.
    Selection,
}

/// The zoom command an id names, or None.
pub fn zoom_command(id: &str) -> Option<ZoomTo> {
    match id {
        "zoom-fit" => Some(ZoomTo::Fit),
        "zoom-selection" => Some(ZoomTo::Selection),
        _ => None,
    }
}

/// The pointer gesture in progress, as `WfCanvas.gesture` names it; Esc cancels it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    None,
    /// Cards are being dragged.
    Drag,
    /// The canvas is being panned.
    Pan,
    /// A selection rectangle is being drawn.
    Marquee,
    /// A new connection is being dragged from a card's handle.
    Link,
    /// A frame is being resized from one of its handles; Slint draws it until the release.
    Resize,
}

impl Gesture {
    pub fn of(name: &str) -> Gesture {
        match name {
            "drag" => Gesture::Drag,
            "pan" => Gesture::Pan,
            "marquee" => Gesture::Marquee,
            "link" => Gesture::Link,
            "resize" => Gesture::Resize,
            _ => Gesture::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    const KEYS: &str = include_str!("../../ui/screens/workflows/command-keys.slint");

    /// Every command id, in the order the shortcuts are listed.
    const IDS: [&str; 26] = [
        "select-all",
        "copy",
        "cut",
        "paste",
        "duplicate",
        "undo",
        "redo",
        "delete",
        "escape",
        "rename",
        "nudge-left",
        "nudge-right",
        "nudge-up",
        "nudge-down",
        "nudge-left-far",
        "nudge-right-far",
        "nudge-up-far",
        "nudge-down-far",
        "auto-layout",
        "hand",
        "frame-selection",
        "ungroup",
        "run",
        "run-node",
        "zoom-fit",
        "zoom-selection",
    ];

    /// (keys, command ids called) of every `KeyBinding` in the shortcut file.
    fn bindings() -> Vec<(String, Vec<String>)> {
        KEYS.split("KeyBinding {")
            .skip(1)
            .map(|block| {
                let keys = block
                    .split_once("@keys(")
                    .and_then(|(_, rest)| rest.split_once(')'))
                    .map(|(keys, _)| keys.split_whitespace().collect::<String>())
                    .unwrap_or_default();
                let ids = block
                    .split("Workflows.command(\"")
                    .skip(1)
                    .filter_map(|rest| rest.split_once('"').map(|(id, _)| id.to_string()))
                    .collect();
                (keys, ids)
            })
            .collect()
    }

    #[test]
    fn every_id_names_a_command_and_unknown_ids_none() {
        for id in IDS {
            assert!(command(id).is_some() || zoom_command(id).is_some(), "{id}");
        }
        assert_eq!(command("format-disk"), None);
        assert_eq!(command(""), None);
        assert_eq!(zoom_command("format-disk"), None);
        // A zoom id is never also a graph command, so the two dispatchers cannot both run it.
        assert_eq!(command("zoom-fit"), None);
    }

    #[test]
    fn every_shortcut_is_declared_once_and_runs_exactly_one_known_command() {
        let all = bindings();
        assert!(all.len() >= IDS.len(), "{} bindings", all.len());
        let mut seen: HashMap<String, String> = HashMap::new();
        for (keys, ids) in &all {
            assert!(!keys.is_empty(), "a KeyBinding without keys");
            assert_eq!(ids.len(), 1, "{keys} runs {ids:?}");
            assert!(
                command(&ids[0]).is_some() || zoom_command(&ids[0]).is_some(),
                "{keys} runs unknown {}",
                ids[0]
            );
            if let Some(before) = seen.insert(keys.clone(), ids[0].clone()) {
                panic!("{keys} is declared twice ({before} and {})", ids[0]);
            }
        }
    }

    #[test]
    fn every_command_is_reachable_from_the_keyboard() {
        let all = bindings();
        for id in IDS {
            assert!(
                all.iter().any(|(_, ids)| ids.iter().any(|i| i == id)),
                "no shortcut runs {id}"
            );
        }
    }

    #[test]
    fn the_documented_shortcuts_run_their_commands() {
        let by_keys: HashMap<String, String> = bindings()
            .into_iter()
            .map(|(keys, ids)| (keys, ids[0].clone()))
            .collect();
        for (keys, id) in [
            ("Control+A", "select-all"),
            ("Control+C", "copy"),
            ("Control+X", "cut"),
            ("Control+V", "paste"),
            ("Control+D", "duplicate"),
            ("Control+Z", "undo"),
            ("Control+Y", "redo"),
            ("Control+Shift+Z", "redo"),
            ("Delete", "delete"),
            ("Backspace", "delete"),
            ("Escape", "escape"),
            ("F2", "rename"),
            ("LeftArrow", "nudge-left"),
            ("Shift+DownArrow", "nudge-down-far"),
            ("Control+L", "auto-layout"),
            ("H", "hand"),
            ("Control+G", "frame-selection"),
            ("Control+Shift+G", "ungroup"),
            ("Control+Return", "run-node"),
            ("Control+Shift+Return", "run"),
            ("Shift+\"1\"", "zoom-fit"),
            ("Shift+\"!\"", "zoom-fit"),
            ("Shift+\"2\"", "zoom-selection"),
            ("Shift+\"@\"", "zoom-selection"),
        ] {
            assert_eq!(by_keys.get(keys).map(String::as_str), Some(id), "{keys}");
        }
    }

    #[test]
    fn the_zoom_ids_name_the_two_zoom_commands() {
        assert_eq!(zoom_command("zoom-fit"), Some(ZoomTo::Fit));
        assert_eq!(zoom_command("zoom-selection"), Some(ZoomTo::Selection));
        assert_eq!(zoom_command("hand"), None);
    }

    #[test]
    fn arrows_move_sixteen_units_and_shift_arrows_sixty_four() {
        assert_eq!(command("nudge-left"), Some(Command::Nudge(-16.0, 0.0)));
        assert_eq!(command("nudge-down"), Some(Command::Nudge(0.0, 16.0)));
        assert_eq!(command("nudge-right-far"), Some(Command::Nudge(64.0, 0.0)));
        assert_eq!(command("nudge-up-far"), Some(Command::Nudge(0.0, -64.0)));
    }

    #[test]
    fn a_gesture_is_read_from_its_name_and_anything_else_is_none() {
        assert_eq!(Gesture::of("drag"), Gesture::Drag);
        assert_eq!(Gesture::of("pan"), Gesture::Pan);
        assert_eq!(Gesture::of("marquee"), Gesture::Marquee);
        assert_eq!(Gesture::of("link"), Gesture::Link);
        assert_eq!(Gesture::of("resize"), Gesture::Resize);
        assert_eq!(Gesture::of(""), Gesture::None);
        assert_eq!(Gesture::of("rotate"), Gesture::None);
    }
}
