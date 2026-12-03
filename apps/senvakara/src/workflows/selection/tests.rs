//! Tests of the selection rules: plain, Ctrl and Shift presses, marquees and what a delete or an
//! undo leaves selected.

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

#[test]
fn a_selected_group_goes_once_its_frame_is_gone() {
    let mut s = Selection::default();
    s.select_group("g1");
    s.retain_group(|id| id == "g1");
    assert_eq!(s.group(), Some("g1"));
    s.retain_group(|_| false);
    assert!(s.is_empty());
}

#[test]
fn a_plain_press_on_an_unselected_card_selects_it_alone_and_lifts_it() {
    let mut s = Selection::default();
    s.replace(["a", "b"]);
    let press = s.press("c", false, false);
    assert_eq!(nodes(&s), ["c"]);
    assert_eq!(
        press,
        Press {
            lift: true,
            collapse: false
        }
    );
}

#[test]
fn a_plain_press_inside_a_selection_keeps_it_for_the_drag_and_collapses_on_a_click() {
    let mut s = Selection::default();
    s.replace(["a", "b"]);
    let press = s.press("b", false, false);
    assert_eq!(nodes(&s), ["a", "b"]);
    assert!(press.lift && press.collapse);
    // A lone selected card has nothing to collapse.
    s.only("a");
    assert!(!s.press("a", false, false).collapse);
}

#[test]
fn ctrl_toggles_the_card_and_lifts_only_when_it_ends_up_selected() {
    let mut s = Selection::default();
    s.only("a");
    assert!(s.press("b", true, false).lift);
    assert_eq!(nodes(&s), ["a", "b"]);
    let press = s.press("a", true, false);
    assert!(!press.lift && !press.collapse);
    assert_eq!(nodes(&s), ["b"]);
}

#[test]
fn shift_adds_the_card_and_never_removes_one() {
    let mut s = Selection::default();
    s.only("a");
    assert!(s.press("b", false, true).lift);
    assert!(s.press("b", false, true).lift);
    assert_eq!(nodes(&s), ["a", "b"]);
}

#[test]
fn pressing_a_card_drops_a_selected_connection_whatever_the_keys() {
    for (toggle, add) in [(false, false), (true, false), (false, true)] {
        let mut s = Selection::default();
        s.select_edge("x", "y");
        s.press("a", toggle, add);
        assert_eq!((s.edge(), nodes(&s)), (None, vec!["a"]));
    }
}

#[test]
fn a_marquee_replaces_adds_or_toggles_by_the_keys_held() {
    assert_eq!(Sweep::of(false, false), Sweep::Replace);
    assert_eq!(Sweep::of(false, true), Sweep::Add);
    assert_eq!(Sweep::of(true, true), Sweep::Toggle);

    let mut s = Selection::default();
    s.replace(["a", "b"]);
    s.sweep(["b", "c"], Sweep::Replace);
    assert_eq!(nodes(&s), ["b", "c"]);
    s.sweep(["a", "c"], Sweep::Add);
    assert_eq!(nodes(&s), ["b", "c", "a"]);
    s.sweep(["a", "d"], Sweep::Toggle);
    assert_eq!(nodes(&s), ["b", "c", "d"]);
    // An empty marquee without keys selects nothing; with Shift it keeps what was there.
    s.sweep(["b"], Sweep::Add);
    assert_eq!(nodes(&s), ["b", "c", "d"]);
    s.sweep([], Sweep::Replace);
    assert!(s.is_empty());
}

#[test]
fn a_connection_that_an_undo_took_away_is_no_longer_selected() {
    let mut s = Selection::default();
    s.select_edge("a", "b");
    s.retain_edge(|from, to| (from, to) == ("a", "b"));
    assert_eq!(s.edge(), Some(("a", "b")));
    s.retain_edge(|_, _| false);
    assert_eq!(s.edge(), None);
}
