use senvakara_app::workflow::{group_of, History, MAX_GROUPS};

use super::*;
use crate::workflows::edit::add_node;
use crate::workflows::undo::{record_edit, step};

fn frame(id: &str, x: f32, y: f32, w: f32, h: f32) -> Group {
    Group {
        id: id.into(),
        title: id.into(),
        color: 0,
        x,
        y,
        w,
        h,
    }
}

/// A workflow with a node whose card's top-left corner is at each of `corners`: `n1`, `n2`, ...
fn nodes_at(corners: &[(f32, f32)]) -> Workflow {
    let mut wf = Workflow::default();
    for &(x, y) in corners {
        add_node(&mut wf, "automation.custom_script", x, y);
    }
    wf
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_node_belongs_to_the_smallest_frame_that_contains_its_centre() {
    // Centre of n1 is (110, 42); of n2 (510, 42); of n3 (1010, 1042).
    let mut wf = nodes_at(&[(0.0, 0.0), (400.0, 0.0), (900.0, 1000.0)]);
    wf.groups = vec![
        frame("outer", -50.0, -50.0, 800.0, 400.0),
        frame("inner", -20.0, -20.0, 300.0, 200.0),
    ];
    assert_eq!(members(&wf, "inner"), ids(&["n1"]));
    assert_eq!(members(&wf, "outer"), ids(&["n2"]));
    assert!(frame_of(&wf, &wf.nodes[2]).is_none());
}

#[test]
fn overlapping_frames_of_equal_size_give_the_node_to_the_first() {
    let mut wf = nodes_at(&[(0.0, 0.0)]);
    wf.groups = vec![
        frame("a", -100.0, -100.0, 300.0, 300.0),
        frame("b", 0.0, 0.0, 300.0, 300.0),
    ];
    assert_eq!(members(&wf, "a"), ids(&["n1"]));
    assert!(members(&wf, "b").is_empty());
    // A smaller overlapping frame wins whatever its place in the list.
    wf.groups.push(frame("c", 100.0, 40.0, 50.0, 50.0));
    assert_eq!(members(&wf, "c"), ids(&["n1"]));
}

#[test]
fn the_frame_under_a_point_follows_the_graph_rule_on_every_edge() {
    let mut wf = nodes_at(&[(0.0, 0.0)]);
    wf.groups = vec![frame("a", 0.0, 0.0, 100.0, 100.0)];
    assert_eq!(frame_at(&wf, 0.0, 0.0).map(|g| g.id.as_str()), Some("a"));
    assert!(frame_at(&wf, 100.0, 50.0).is_none());
    assert!(frame_at(&wf, 50.0, 100.0).is_none());
    // Membership is the crate's `group_of`, so the canvas and the graph agree, nested and
    // overlapping frames included.
    wf.groups.push(frame("inside", 10.0, 10.0, 50.0, 50.0));
    wf.groups.push(frame("same", 0.0, 0.0, 100.0, 100.0));
    for (x, y) in [
        (-200.0, 0.0),
        (-110.0, -42.0),
        (0.0, 0.0),
        (-111.0, 57.0),
        (-80.0, -20.0),
    ] {
        wf.nodes[0].x = x;
        wf.nodes[0].y = y;
        let graph = group_of(&wf, &wf.nodes[0], NODE_W, NODE_H).map(|g| &g.id);
        assert_eq!(
            frame_of(&wf, &wf.nodes[0]).map(|g| &g.id),
            graph,
            "at {x}, {y}"
        );
    }
}

#[test]
fn a_frame_around_a_selection_pads_it_and_leaves_room_for_the_title() {
    let mut wf = nodes_at(&[(100.0, 200.0), (500.0, 360.0), (2000.0, 2000.0)]);
    let selection = ids(&["n1", "n2"]);
    let (x, y, w, h) = around(&wf, &selection).unwrap();
    assert_eq!((x, y), (100.0 - PAD, 200.0 - PAD - TITLE_H));
    assert_eq!(
        (w, h),
        (
            400.0 + NODE_W + 2.0 * PAD,
            160.0 + NODE_H + 2.0 * PAD + TITLE_H
        )
    );
    let id = create_around(&mut wf, &selection).unwrap();
    assert_eq!(members(&wf, &id), selection);
    let g = group(&wf, &id).unwrap();
    assert_eq!((g.title.as_str(), g.color), ("Group 1", 0));
    assert!(around(&wf, &ids(&["gone"])).is_none());
    assert!(create_around(&mut wf, &[]).is_none());
}

#[test]
fn new_frames_take_the_next_title_colour_and_id() {
    let mut wf = Workflow::default();
    let a = create_at(&mut wf, 10.0, 10.0).unwrap();
    let b = create_at(&mut wf, 600.0, 10.0).unwrap();
    assert_eq!((a.as_str(), b.as_str()), ("g1", "g2"));
    assert_eq!(wf.groups[1].title, "Group 2");
    assert_eq!(wf.groups[1].color, 1);
    // A frame made here lands on the grid.
    assert_eq!((wf.groups[0].x, wf.groups[0].y), (16.0, 16.0));
    // The colour wraps around the palette, and a freed title is used again.
    wf.groups[1].color = GROUP_COLORS - 1;
    remove(&mut wf, "g1");
    let c = create_at(&mut wf, 0.0, 600.0).unwrap();
    let g = group(&wf, &c).unwrap();
    assert_eq!(
        (c.as_str(), g.title.as_str(), g.color),
        ("g1", "Group 1", 0)
    );
}

#[test]
fn no_frame_is_added_past_the_limit() {
    let mut wf = Workflow::default();
    for i in 0..MAX_GROUPS {
        assert!(create_at(&mut wf, i as f32 * 10.0, 0.0).is_some());
    }
    assert!(create_at(&mut wf, 0.0, 0.0).is_none());
    assert_eq!(wf.groups.len(), MAX_GROUPS);
    assert!(FULL.contains(&MAX_GROUPS.to_string()), "{FULL}");
}

#[test]
fn a_frame_moves_with_its_members_and_the_frames_inside_it() {
    let mut wf = nodes_at(&[(0.0, 0.0), (300.0, 300.0), (2000.0, 0.0), (40.0, 600.0)]);
    wf.groups = vec![
        frame("outer", -100.0, -100.0, 1000.0, 1000.0),
        frame("inner", 250.0, 250.0, 400.0, 300.0),
        // Overlaps the outer frame without lying inside it: it stays.
        frame("side", 0.0, 550.0, 1200.0, 200.0),
    ];
    let lift = lift(&wf, "outer");
    assert_eq!(lift.frames, ids(&["outer", "inner"]));
    assert_eq!(lift.nodes, ids(&["n1", "n2"]));
    shift(&mut wf, &lift, 32.0, -16.0);
    assert_eq!((wf.nodes[0].x, wf.nodes[0].y), (32.0, -16.0));
    assert_eq!((wf.nodes[1].x, wf.nodes[1].y), (332.0, 284.0));
    assert_eq!((wf.nodes[2].x, wf.nodes[3].x), (2000.0, 40.0));
    assert_eq!((wf.groups[0].x, wf.groups[1].y), (-68.0, 234.0));
    assert_eq!(wf.groups[2].x, 0.0);
    assert_eq!(super::lift(&wf, "gone"), Lift::default());
}

#[test]
fn ten_members_move_with_their_frame() {
    let corners: Vec<(f32, f32)> = (0..10).map(|i| (i as f32 * 240.0, 0.0)).collect();
    let mut wf = nodes_at(&corners);
    let all: Vec<String> = wf.nodes.iter().map(|n| n.id.clone()).collect();
    let id = create_around(&mut wf, &all).unwrap();
    let lift = lift(&wf, &id);
    assert_eq!(lift.nodes.len(), 10);
    shift(&mut wf, &lift, 0.0, 160.0);
    assert!(wf.nodes.iter().all(|n| n.y == 160.0));
    assert_eq!(members(&wf, &id), all);
}

#[test]
fn a_resize_keeps_the_minimum_size_and_lands_on_the_grid() {
    let g = frame("a", 0.0, 0.0, 400.0, 300.0);
    // Bottom-right corner, snapped.
    assert_eq!(
        resized(&g, (1, 1), (37.0, 7.0), false),
        (0.0, 0.0, 432.0, 304.0)
    );
    // Left side dragged past the right one stops at the minimum width.
    assert_eq!(
        resized(&g, (-1, 0), (900.0, 0.0), false),
        (400.0 - MIN_W, 0.0, MIN_W, 300.0)
    );
    // Top side dragged up grows the frame.
    assert_eq!(
        resized(&g, (0, -1), (0.0, -50.0), false),
        (0.0, -48.0, 400.0, 348.0)
    );
    // Bottom side cannot pass the top one either.
    assert_eq!(
        resized(&g, (0, 1), (0.0, -900.0), false),
        (0.0, 0.0, 400.0, MIN_H)
    );
    // Alt: exactly where the pointer left the side.
    assert_eq!(
        resized(&g, (1, 0), (37.5, 0.0), true),
        (0.0, 0.0, 437.5, 300.0)
    );
    // A side the handle does not hold never moves, and a press without a move changes nothing.
    assert_eq!(
        resized(&g, (1, 0), (0.0, 90.0), false),
        (0.0, 0.0, 400.0, 300.0)
    );
    let off = frame("b", 5.0, 5.0, 400.0, 300.0);
    assert_eq!(
        resized(&off, (-1, -1), (0.0, 0.0), false),
        (5.0, 5.0, 400.0, 300.0)
    );
}

#[test]
fn titles_are_trimmed_colours_stay_in_the_palette_and_a_title_is_always_shown() {
    let mut wf = Workflow::default();
    let id = create_at(&mut wf, 0.0, 0.0).unwrap();
    set_title(&mut wf, &id, "  Web tier  ");
    assert_eq!(wf.groups[0].title, "Web tier");
    set_title(&mut wf, &id, &"x".repeat(500));
    assert_eq!(wf.groups[0].title.chars().count(), MAX_TITLE_LEN);
    set_color(&mut wf, &id, 5);
    set_color(&mut wf, &id, GROUP_COLORS);
    assert_eq!(wf.groups[0].color, 5);
    assert_eq!(color_name(5), "Yellow");
    set_title(&mut wf, &id, "   ");
    assert_eq!(shown_title(&wf.groups[0]), "Untitled frame");
    assert_eq!(
        (count_text(0), count_text(1), count_text(4)),
        ("No nodes".into(), "1 node".into(), "4 nodes".into())
    );
}

#[test]
fn the_palette_words_match_the_eight_theme_colours() {
    let theme = include_str!("../../../ui/theme.slint");
    let list = theme
        .split_once("frame-hues: [")
        .and_then(|(_, rest)| rest.split_once(']'))
        .map(|(list, _)| list)
        .expect("Theme.frame-hues");
    assert_eq!(list.matches('#').count(), COLOR_NAMES.len());
    assert_eq!(COLOR_NAMES.len(), usize::from(GROUP_COLORS));
    let inspector = include_str!("../../../ui/screens/workflows/inspector/frame.slint");
    let words = format!("[{}]", COLOR_NAMES.map(|w| format!("\"{w}\"")).join(", "));
    assert!(
        inspector.contains(&words),
        "the inspector's swatches are not {words}"
    );
}

#[test]
fn ungroup_keeps_the_nodes_and_deleting_with_members_removes_them_and_their_links() {
    let mut wf = nodes_at(&[(0.0, 0.0), (300.0, 0.0), (2000.0, 0.0)]);
    let id = create_around(&mut wf, &ids(&["n1", "n2"])).unwrap();
    wf.edges.push(senvakara_app::workflow::Edge {
        from: "n1".into(),
        to: "n3".into(),
        kind: senvakara_app::workflow::EdgeKind::After,
        when: Default::default(),
    });
    let mut kept = wf.clone();
    remove(&mut kept, &id);
    assert!(kept.groups.is_empty());
    assert_eq!(kept.nodes.len(), 3);
    remove_with_members(&mut wf, &id);
    assert!(wf.groups.is_empty());
    assert_eq!(wf.nodes.len(), 1);
    assert!(wf.edges.is_empty());
}

#[test]
fn nested_frames_are_drawn_after_the_frames_around_them() {
    let wf = Workflow {
        groups: vec![
            frame("small", 0.0, 0.0, 100.0, 100.0),
            frame("big", 0.0, 0.0, 900.0, 900.0),
            frame("mid", 0.0, 0.0, 300.0, 300.0),
        ],
        ..Workflow::default()
    };
    assert_eq!(draw_order(&wf), vec![1, 2, 0]);
}

#[test]
fn the_outline_lists_loose_nodes_first_then_each_frame_with_its_members() {
    let mut wf = nodes_at(&[(0.0, 0.0), (2000.0, 0.0), (300.0, 0.0), (4000.0, 0.0)]);
    let first = create_around(&mut wf, &ids(&["n3"])).unwrap();
    let second = create_around(&mut wf, &ids(&["n1"])).unwrap();
    let _empty = create_at(&mut wf, 9000.0, 9000.0).unwrap();
    assert_eq!((first.as_str(), second.as_str()), ("g1", "g2"));
    let node = |index| Line::Node {
        index,
        framed: true,
    };
    assert_eq!(
        outline(&wf),
        vec![
            Line::Node {
                index: 1,
                framed: false
            },
            Line::Node {
                index: 3,
                framed: false
            },
            Line::Heading(0),
            node(2),
            Line::Heading(1),
            node(0),
            Line::Heading(2),
        ]
    );
}

/// Runs `change` through the edit choke point.
fn edit(wf: &mut Workflow, h: &mut History, change: impl FnOnce(&mut Workflow)) {
    record_edit(wf, h, None, change);
}

#[test]
fn creating_moving_resizing_recolouring_and_deleting_a_frame_each_undo_as_one_step() {
    let mut wf = nodes_at(&[(0.0, 0.0), (300.0, 0.0)]);
    let mut h = History::new(wf.clone());
    let mut states = vec![wf.clone()];
    edit(&mut wf, &mut h, |g| {
        create_around(g, &ids(&["n1", "n2"]));
    });
    states.push(wf.clone());
    edit(&mut wf, &mut h, |g| {
        let lift = lift(g, "g1");
        shift(g, &lift, 64.0, 32.0);
    });
    states.push(wf.clone());
    edit(&mut wf, &mut h, |g| {
        resize(g, "g1", (1, 1), (100.0, 100.0), false)
    });
    states.push(wf.clone());
    edit(&mut wf, &mut h, |g| set_color(g, "g1", 3));
    states.push(wf.clone());
    edit(&mut wf, &mut h, |g| set_title(g, "g1", "Web"));
    states.push(wf.clone());
    edit(&mut wf, &mut h, |g| remove_with_members(g, "g1"));
    states.push(wf.clone());
    assert!(wf.nodes.is_empty() && wf.groups.is_empty());
    for (back, state) in states.iter().enumerate().rev().skip(1) {
        assert!(step(&mut wf, &mut h, false));
        assert_eq!(&wf, state, "after undoing to step {back}");
    }
    assert!(!step(&mut wf, &mut h, false));
    for (forward, state) in states.iter().enumerate().skip(1) {
        assert!(step(&mut wf, &mut h, true));
        assert_eq!(&wf, state, "after redoing to step {forward}");
    }
}
