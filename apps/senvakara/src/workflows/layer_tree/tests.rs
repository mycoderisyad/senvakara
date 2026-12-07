use senvakara_app::workflow::Group;

use super::*;
use crate::workflows::edit::add_node;

fn frame(id: &str, x: f32, y: f32, w: f32, h: f32) -> Group {
    Group {
        id: id.into(),
        title: id.into(),
        color: 2,
        x,
        y,
        w,
        h,
    }
}

/// A workflow with a script node whose card's top-left corner is at each of `corners`: `n1`,
/// `n2`, ... Their centres are 110 right and 42 below.
fn nodes_at(corners: &[(f32, f32)]) -> Workflow {
    let mut wf = Workflow::default();
    for &(x, y) in corners {
        add_node(&mut wf, "automation.custom_script", x, y);
    }
    wf
}

fn built(wf: &Workflow, collapsed: &[&str], selection: &Selection) -> Vec<Row> {
    let catalog = Catalog::bundled().unwrap();
    let collapsed = collapsed.iter().map(|id| id.to_string()).collect();
    rows(wf, &catalog, &collapsed, selection)
}

/// Each row as "depth:id".
fn shape(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .map(|row| format!("{}:{}", row.depth, row.id))
        .collect()
}

/// Two loose nodes, and an outer frame holding a node and an inner frame with a node of its own.
fn nested() -> Workflow {
    let mut wf = nodes_at(&[
        (2000.0, 0.0),  // n1, loose, right of everything
        (20.0, 300.0),  // n2, in "inner"
        (500.0, 100.0), // n3, in "outer" only
        (0.0, 2000.0),  // n4, loose, below everything
    ]);
    wf.groups = vec![
        frame("inner", 0.0, 250.0, 300.0, 200.0),
        frame("outer", -50.0, 50.0, 900.0, 500.0),
    ];
    wf
}

#[test]
fn frames_nest_by_containment_and_hold_the_nodes_whose_centre_they_contain() {
    let rows = built(&nested(), &[], &Selection::default());
    assert_eq!(
        shape(&rows),
        ["0:n1", "0:outer", "1:n3", "1:inner", "2:n2", "0:n4"]
    );
    let outer = &rows[1];
    assert_eq!(
        (outer.kind, outer.has_children, outer.color),
        (Kind::Frame, true, 2)
    );
    assert_eq!(rows[3].parent, Some(1));
    assert_eq!(rows[4].parent, Some(3));
    assert_eq!((rows[0].parent, rows[5].parent), (None, None));
    assert_eq!(rows[4].kind, Kind::Node);
}

#[test]
fn rows_are_ordered_top_to_bottom_then_left_to_right_and_ties_keep_the_graph_order() {
    let wf = nodes_at(&[(300.0, 100.0), (0.0, 100.0), (500.0, 0.0), (0.0, 100.0)]);
    let rows = built(&wf, &[], &Selection::default());
    assert_eq!(shape(&rows), ["0:n3", "0:n2", "0:n4", "0:n1"]);
}

#[test]
fn a_frame_that_only_overlaps_another_stays_beside_it() {
    let mut wf = nodes_at(&[]);
    wf.groups = vec![
        frame("a", 0.0, 0.0, 400.0, 400.0),
        frame("b", 300.0, 100.0, 400.0, 400.0),
    ];
    let rows = built(&wf, &[], &Selection::default());
    assert_eq!(shape(&rows), ["0:a", "0:b"]);
    assert!(!rows[0].has_children);
}

#[test]
fn of_two_frames_on_the_same_rectangle_the_first_holds_the_second() {
    let mut wf = nodes_at(&[(10.0, 10.0)]);
    wf.groups = vec![
        frame("first", 0.0, 0.0, 400.0, 400.0),
        frame("second", 0.0, 0.0, 400.0, 400.0),
    ];
    let rows = built(&wf, &[], &Selection::default());
    // The node is the first frame's (`groups::frame_of`); it sorts after the frame at (0, 0).
    assert_eq!(shape(&rows), ["0:first", "1:second", "1:n1"]);
}

#[test]
fn a_collapsed_frame_hides_everything_inside_it() {
    let wf = nested();
    let rows = built(&wf, &["outer"], &Selection::default());
    assert_eq!(shape(&rows), ["0:n1", "0:outer", "0:n4"]);
    assert!(rows[1].collapsed && rows[1].has_children);

    let rows = built(&wf, &["inner"], &Selection::default());
    assert_eq!(shape(&rows), ["0:n1", "0:outer", "1:n3", "1:inner", "0:n4"]);
    assert!(rows[3].collapsed && !rows[1].collapsed);
}

#[test]
fn an_empty_frame_has_no_chevron_and_is_never_collapsed() {
    let mut wf = nodes_at(&[]);
    wf.groups = vec![frame("empty", 0.0, 0.0, 400.0, 400.0)];
    let rows = built(&wf, &["empty"], &Selection::default());
    assert_eq!(
        (rows.len(), rows[0].has_children, rows[0].collapsed),
        (1, false, false)
    );
}

#[test]
fn an_empty_workflow_has_no_rows() {
    assert!(built(&Workflow::default(), &[], &Selection::default()).is_empty());
}

#[test]
fn selected_nodes_and_the_selected_frame_are_flagged() {
    let wf = nested();
    let mut selection = Selection::default();
    selection.add("n2");
    selection.add("n4");
    let rows = built(&wf, &[], &selection);
    let selected: Vec<&str> = rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(selected, ["n2", "n4"]);

    selection.select_group("inner");
    let rows = built(&wf, &[], &selection);
    let selected: Vec<&str> = rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(selected, ["inner"]);
}

#[test]
fn a_row_shows_the_title_and_the_picture_of_its_card() {
    let mut wf = nodes_at(&[(0.0, 0.0)]);
    add_node(&mut wf, "no.such_module", 0.0, 500.0);
    wf.nodes[0].title = "Deploy".into();
    wf.groups = vec![Group {
        title: "  ".into(),
        ..frame("g1", 1000.0, 0.0, 200.0, 200.0)
    }];
    let rows = built(&wf, &[], &Selection::default());
    assert_eq!(rows[0].title, "Deploy");
    assert_eq!(rows[0].icon, Some(Glyph::Own("terminal")));
    assert_eq!(
        (rows[1].title.as_str(), rows[1].icon),
        ("Untitled frame", None)
    );
    // A module the catalog does not know is named by its id and has no picture.
    assert_eq!(
        (rows[2].title.as_str(), rows[2].icon),
        ("no.such_module", None)
    );
}

#[test]
fn a_screen_reader_hears_what_a_row_is_and_the_frame_it_is_in() {
    let mut wf = nested();
    wf.nodes[1].title = "Install Docker".into();
    let rows = built(&wf, &[], &Selection::default());
    assert_eq!(label(&rows, 1), "outer, frame");
    assert_eq!(label(&rows, 3), "inner, frame, in outer");
    assert_eq!(label(&rows, 4), "Install Docker, node, in inner");
    assert_eq!(label(&rows, 99), "");
}

#[test]
fn up_and_down_move_one_row_and_stop_at_the_ends() {
    let rows = built(&nested(), &[], &Selection::default());
    assert_eq!(step(&rows, None, Key::Down), Step::To(0));
    assert_eq!(step(&rows, None, Key::Up), Step::To(5));
    assert_eq!(step(&rows, Some(2), Key::Down), Step::To(3));
    assert_eq!(step(&rows, Some(5), Key::Down), Step::To(5));
    assert_eq!(step(&rows, Some(0), Key::Up), Step::To(0));
    assert_eq!(step(&rows, Some(3), Key::Home), Step::To(0));
    assert_eq!(step(&rows, Some(3), Key::End), Step::To(5));
    // A row that is gone counts as none.
    assert_eq!(step(&rows, Some(40), Key::Down), Step::To(0));
    assert_eq!(step(&[], None, Key::Down), Step::Stay);
    assert_eq!(step(&[], Some(0), Key::End), Step::Stay);
}

#[test]
fn left_collapses_a_frame_then_goes_to_the_frame_around_and_right_does_the_reverse() {
    let wf = nested();
    let open = built(&wf, &[], &Selection::default());
    // "outer" is row 1, "inner" row 3, its node row 4.
    assert_eq!(step(&open, Some(1), Key::Left), Step::Fold(1, true));
    assert_eq!(step(&open, Some(1), Key::Right), Step::To(2));
    assert_eq!(step(&open, Some(4), Key::Left), Step::To(3));
    assert_eq!(step(&open, Some(4), Key::Right), Step::Stay);
    assert_eq!(step(&open, Some(0), Key::Left), Step::Stay);
    assert_eq!(step(&open, None, Key::Left), Step::Stay);

    let folded = built(&wf, &["inner"], &Selection::default());
    assert_eq!(step(&folded, Some(3), Key::Right), Step::Fold(3, false));
    assert_eq!(step(&folded, Some(3), Key::Left), Step::To(1));
}

#[test]
fn only_the_keys_of_the_list_have_a_name() {
    assert_eq!(Key::named("left"), Some(Key::Left));
    assert_eq!(Key::named("end"), Some(Key::End));
    assert_eq!(Key::named("delete"), None);
}

#[test]
fn an_item_that_is_all_on_screen_leaves_the_view_alone() {
    let view = View::default();
    let card = Rect {
        x: 0.0,
        y: 0.0,
        w: 220.0,
        h: 84.0,
    };
    assert_eq!(reveal(view, (800.0, 600.0), &card), None);
    // No size yet: nothing to centre in.
    assert_eq!(reveal(view, (0.0, 0.0), &card), None);
}

#[test]
fn an_item_off_screen_is_centred_at_the_same_zoom() {
    let view = View {
        pan_x: 40.0,
        pan_y: 40.0,
        zoom: 0.5,
    };
    let card = Rect {
        x: 3000.0,
        y: 1000.0,
        w: 220.0,
        h: 84.0,
    };
    let moved = reveal(view, (800.0, 600.0), &card).unwrap();
    assert_eq!(moved.zoom, 0.5);
    // Its centre (3110, 1042) lands on the canvas centre (400, 300).
    assert_eq!(moved.to_screen(3110.0, 1042.0), (400.0, 300.0));
    // Once there it is on screen, so a second click does not move the view.
    assert_eq!(reveal(moved, (800.0, 600.0), &card), None);
    // Half over the edge counts as off screen.
    let edge = Rect { x: -100.0, ..card };
    assert!(reveal(View::default(), (5000.0, 5000.0), &edge).is_some());
}

#[test]
fn a_frame_larger_than_the_canvas_is_centred_once_and_then_left_alone() {
    let frame = Rect {
        x: 0.0,
        y: 0.0,
        w: 4000.0,
        h: 3000.0,
    };
    let moved = reveal(View::default(), (800.0, 600.0), &frame).unwrap();
    assert_eq!(moved.to_screen(2000.0, 1500.0), (400.0, 300.0));
    assert_eq!(reveal(moved, (800.0, 600.0), &frame), None);
}
