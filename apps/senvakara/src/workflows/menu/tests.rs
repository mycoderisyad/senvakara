use std::collections::HashSet;

use super::*;

fn ids(target: Target, facts: &Facts) -> Vec<String> {
    items(target, facts).into_iter().map(|i| i.id).collect()
}

fn labels(target: Target, facts: &Facts) -> Vec<String> {
    items(target, facts).into_iter().map(|i| i.label).collect()
}

fn item(target: Target, facts: &Facts, id: &str) -> MenuItem {
    items(target, facts)
        .into_iter()
        .find(|i| i.id == id)
        .unwrap_or_else(|| panic!("no {id} on {target:?}"))
}

/// A workflow with nodes, frames and something copied: every item usable.
fn busy() -> Facts {
    Facts {
        clipboard: true,
        nodes: 4,
        frames: 1,
        members: 2,
        tidy_block: None,
        run_block: None,
        log: true,
    }
}

#[test]
fn a_frame_that_cannot_be_tidied_says_why_and_an_empty_one_says_that_first() {
    let no_room = Facts {
        tidy_block: Some("No room."),
        ..busy()
    };
    let it = item(Target::Frame(0), &no_room, "tidy-frame");
    assert_eq!((it.enabled, it.reason.as_str()), (false, "No room."));
    assert!(item(Target::Frame(0), &no_room, "select-members").enabled);

    let empty = Facts {
        members: 0,
        ..no_room
    };
    let it = item(Target::Frame(0), &empty, "tidy-frame");
    assert_eq!(it.reason.as_str(), "This frame holds no nodes.");
}

fn every_target() -> Vec<Target> {
    let mut all = vec![
        Target::Node,
        Target::Many,
        Target::Edge(EdgeKind::Target),
        Target::Edge(EdgeKind::After),
        Target::Edge(EdgeKind::DependsOn),
        Target::Canvas,
    ];
    all.extend((0..GROUP_COLORS).map(Target::Frame));
    all
}

#[test]
fn a_node_offers_details_rename_the_clipboard_a_frame_and_delete() {
    assert_eq!(
        labels(Target::Node, &busy()),
        [
            "Details",
            "Rename",
            "Run this node (only this one)",
            "Run from here",
            "Check this node",
            "Show log",
            "Duplicate",
            "Copy",
            "Cut",
            "Add to new frame",
            "Delete"
        ]
    );
}

#[test]
fn several_nodes_offer_what_applies_to_all_of_them() {
    assert_eq!(
        labels(Target::Many, &busy()),
        [
            "Duplicate",
            "Copy",
            "Cut",
            "Frame selection",
            "Run selected nodes",
            "Check selected nodes",
            "Delete"
        ]
    );
}

#[test]
fn a_connection_can_be_deleted_and_an_order_one_switched_to_the_other_kind() {
    let facts = busy();
    assert_eq!(ids(Target::Edge(EdgeKind::Target), &facts), ["delete"]);
    assert_eq!(
        labels(Target::Edge(EdgeKind::After), &facts),
        ["Change to: uses the service of", "Delete connection"]
    );
    assert_eq!(
        ids(Target::Edge(EdgeKind::DependsOn), &facts),
        ["edge-after", "delete"]
    );
}

#[test]
fn a_frame_offers_rename_a_run_its_eight_colours_by_word_and_both_ways_to_remove_it() {
    let list = items(Target::Frame(2), &busy());
    let labels: Vec<&str> = list.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Rename",
            "Select members",
            "Tidy up this frame",
            "Run this frame",
            "Check this frame",
            "Colour: Teal",
            "Colour: Blue",
            "Colour: Violet",
            "Colour: Pink",
            "Colour: Orange",
            "Colour: Yellow",
            "Colour: Green",
            "Colour: Grey",
            "Ungroup",
            "Delete frame and members"
        ]
    );
    let checked: Vec<&str> = list
        .iter()
        .filter(|i| i.checked)
        .map(|i| i.id.as_str())
        .collect();
    assert_eq!(checked, ["color-2"]);
}

#[test]
fn the_empty_canvas_offers_paste_select_all_auto_layout_and_a_new_frame() {
    assert_eq!(
        labels(Target::Canvas, &busy()),
        ["Paste", "Select all", "Auto layout", "New frame here"]
    );
    assert!(items(Target::Canvas, &busy()).iter().all(|i| i.enabled));
}

#[test]
fn a_disabled_item_stays_in_the_menu_and_says_why() {
    let empty = Facts::default();
    let paste = item(Target::Canvas, &empty, "paste");
    assert!(!paste.enabled);
    assert!(
        paste.reason.contains("copy nodes first"),
        "{}",
        paste.reason
    );
    for id in ["select-all", "auto-layout"] {
        let it = item(Target::Canvas, &empty, id);
        assert_eq!(
            (it.enabled, it.reason.as_str()),
            (false, "The workflow has no nodes yet.")
        );
    }
    for id in ["select-members", "tidy-frame"] {
        let it = item(Target::Frame(0), &empty, id);
        assert_eq!(
            (it.enabled, it.reason.as_str()),
            (false, "This frame holds no nodes.")
        );
    }
    let full = Facts {
        frames: MAX_GROUPS,
        ..busy()
    };
    for (target, id) in [
        (Target::Node, "frame-selection"),
        (Target::Many, "frame-selection"),
        (Target::Canvas, "new-frame-here"),
    ] {
        let it = item(target, &full, id);
        assert_eq!((it.enabled, it.reason.as_str()), (false, FULL));
    }
    // Every item that is enabled has no reason, and every disabled one has one.
    for target in every_target() {
        for facts in [Facts::default(), busy(), full] {
            for it in items(target, &facts) {
                assert_eq!(it.enabled, it.reason.is_empty(), "{} on {target:?}", it.id);
            }
        }
    }
}

#[test]
fn every_item_id_is_handled_by_exactly_one_action() {
    let mut seen = HashSet::new();
    for target in every_target() {
        for facts in [Facts::default(), busy()] {
            let list = ids(target, &facts);
            let unique: HashSet<&String> = list.iter().collect();
            assert_eq!(unique.len(), list.len(), "an id listed twice on {target:?}");
            for id in list {
                assert!(action(&id).is_some(), "{id} on {target:?} does nothing");
                seen.insert(id);
            }
        }
    }
    // The ids a command already names run that command, the same way as its shortcut.
    for id in [
        "rename",
        "duplicate",
        "copy",
        "cut",
        "delete",
        "paste",
        "select-all",
    ] {
        assert_eq!(action(id), command(id).map(Action::Command), "{id}");
    }
    for id in ["auto-layout", "frame-selection", "ungroup"] {
        assert!(matches!(action(id), Some(Action::Command(_))), "{id}");
    }
    // The menu-only ids are no command, so no shortcut and no menu item share an id by accident.
    for id in [
        "details",
        "new-frame-here",
        "select-members",
        "tidy-frame",
        "delete-frame-and-members",
        "edge-service",
        "edge-after",
        "color-0",
        "color-7",
        "run-from-here",
        "run-frame",
        "run-selection",
        "check-node",
        "check-frame",
        "check-selection",
        "show-log",
    ] {
        assert!(command(id).is_none(), "{id}");
        assert!(seen.contains(id), "{id} is in no menu");
    }
    assert_eq!(action("tidy-frame"), Some(Action::TidyFrame));
    assert_eq!(action("color-3"), Some(Action::Color(3)));
    assert_eq!(action("edge-service"), Some(Action::UsesService(true)));
    assert_eq!(action("color-8"), None);
    assert_eq!(action("color-x"), None);
    // Running a node alone is also a shortcut (Ctrl+Enter).
    assert_eq!(action("run-node"), command("run-node").map(Action::Command));
}

#[test]
fn a_node_a_selection_and_a_frame_offer_their_run_and_check_actions() {
    for target in every_target() {
        let runs: Vec<String> = ids(target, &busy())
            .into_iter()
            .filter(|id| id.starts_with("run") || id.starts_with("check") || id == "show-log")
            .collect();
        match target {
            Target::Node => assert_eq!(
                runs,
                ["run-node", "run-from-here", "check-node", "show-log"]
            ),
            Target::Many => assert_eq!(runs, ["run-selection", "check-selection"]),
            Target::Frame(_) => assert_eq!(runs, ["run-frame", "check-frame"]),
            _ => assert!(runs.is_empty(), "{target:?} offers {runs:?}"),
        }
    }
    // A frame or a selection that cannot run keeps its items and says why.
    for (target, block, ids) in [
        (
            Target::Frame(0),
            NO_FRAME_STEP,
            ["run-frame", "check-frame"],
        ),
        (
            Target::Many,
            NO_SELECTED_STEP,
            ["run-selection", "check-selection"],
        ),
    ] {
        let blocked = Facts {
            run_block: Some(block),
            ..busy()
        };
        for id in ids {
            let it = item(target, &blocked, id);
            assert_eq!((it.enabled, it.reason.as_str()), (false, block));
        }
    }
}

#[test]
fn a_node_that_cannot_run_or_has_no_log_says_why() {
    let blocked = Facts {
        run_block: Some(RUN_GOING),
        log: false,
        ..busy()
    };
    for id in ["run-node", "run-from-here", "check-node"] {
        let it = item(Target::Node, &blocked, id);
        assert_eq!((it.enabled, it.reason.as_str()), (false, RUN_GOING));
    }
    let log = item(Target::Node, &blocked, "show-log");
    assert!(!log.enabled && log.reason.contains("no log"));
    // The label says the scope: only this one node runs.
    assert!(item(Target::Node, &busy(), "run-node")
        .label
        .contains("only this one"));
}

// node actions (ADR-038)
#[test]
fn a_node_menu_lists_its_actions_after_the_run_items_with_their_reasons() {
    let base = items(Target::Node, &Facts::default());
    let rows = vec![
        ("node-start".to_string(), "Start".to_string(), None),
        (
            "node-stop".to_string(),
            "Stop".to_string(),
            Some("It is not running.".to_string()),
        ),
    ];
    let all = with_node_actions(base.clone(), node_action_items(&rows));
    let ids: Vec<&str> = all.iter().map(|i| i.id.as_str()).collect();
    let log = ids.iter().position(|i| *i == "show-log").unwrap();
    assert_eq!(&ids[log + 1..log + 3], ["node-start", "node-stop"]);
    assert_eq!(all.len(), base.len() + 2);
    let stop = &all[log + 2];
    assert!(!stop.enabled && stop.reason == "It is not running.");
    assert!(all[log + 1].divider);
    assert_eq!(action("node-stop"), Some(Action::Node(NodeAction::Stop)));
    assert_eq!(action("node-purge"), None);
}
