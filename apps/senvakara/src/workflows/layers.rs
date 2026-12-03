//! The connection rows, one model per way of drawing them (WF-PROD-10). Slint fixes a `Path`'s
//! dash pattern when the markup is compiled, so a single repeater would need a wrapper item per
//! connection holding one `Path` per pattern; one repeater per pattern draws each connection as
//! one `Path`. Inside a layer connections keep the graph's order; "runs on" links are drawn
//! first, order links over them and links from a stopped service on top.

use std::cell::RefCell;
use std::rc::Rc;

use slint::{Model, VecModel};

use crate::WfEdge;

/// "Runs on" links, dashed.
const RUNS_ON: usize = 0;
/// "Runs after" and "uses the service of" links, solid.
const ORDER: usize = 1;
/// Links from a service that was not running at its last check, dotted.
const DOWN: usize = 2;

/// Which layer draws a connection row.
fn layer(row: &WfEdge) -> usize {
    if row.kind == "target" {
        RUNS_ON
    } else if row.down {
        DOWN
    } else {
        ORDER
    }
}

#[derive(Default)]
pub(super) struct Layers {
    /// Runs on, order, down: the models Slint draws.
    models: [Rc<VecModel<WfEdge>>; 3],
    /// Where each connection of the graph sits, by its index: (layer, row).
    slots: RefCell<Vec<(usize, usize)>>,
}

impl Layers {
    pub(super) fn runs_on(&self) -> Rc<VecModel<WfEdge>> {
        self.models[RUNS_ON].clone()
    }

    pub(super) fn order(&self) -> Rc<VecModel<WfEdge>> {
        self.models[ORDER].clone()
    }

    pub(super) fn down(&self) -> Rc<VecModel<WfEdge>> {
        self.models[DOWN].clone()
    }

    /// The rows of every connection, in graph order. Rows that did not change are left alone,
    /// and a layer keeps its row instances while its count is unchanged.
    pub(super) fn set_all(&self, rows: Vec<WfEdge>) {
        let mut split: [Vec<WfEdge>; 3] = Default::default();
        let mut slots = Vec::with_capacity(rows.len());
        for row in rows {
            let l = layer(&row);
            slots.push((l, split[l].len()));
            split[l].push(row);
        }
        for (model, rows) in self.models.iter().zip(split) {
            super::sync_rows(model, rows);
        }
        *self.slots.borrow_mut() = slots;
    }

    /// The row of connection `index`, written only when it changed. False when it now belongs
    /// to another layer (or is unknown): then only [`Layers::set_all`] can place it.
    pub(super) fn set(&self, index: usize, row: WfEdge) -> bool {
        let Some(&(l, at)) = self.slots.borrow().get(index) else {
            return false;
        };
        if layer(&row) != l {
            return false;
        }
        let model = &self.models[l];
        if model.row_data(at).as_ref() != Some(&row) {
            model.set_row_data(at, row);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(kind: &str, down: bool, x: f32) -> WfEdge {
        WfEdge {
            kind: kind.into(),
            down,
            x,
            ..WfEdge::default()
        }
    }

    fn xs(model: &VecModel<WfEdge>) -> Vec<f32> {
        model.iter().map(|row| row.x).collect()
    }

    #[test]
    fn each_connection_goes_to_the_layer_of_its_pattern_in_graph_order() {
        let layers = Layers::default();
        layers.set_all(vec![
            edge("after", false, 0.0),
            edge("target", false, 1.0),
            edge("depends_on", true, 2.0),
            edge("depends_on", false, 3.0),
            edge("target", false, 4.0),
        ]);
        assert_eq!(xs(&layers.runs_on()), [1.0, 4.0]);
        assert_eq!(xs(&layers.order()), [0.0, 3.0]);
        assert_eq!(xs(&layers.down()), [2.0]);
    }

    #[test]
    fn one_connection_is_rewritten_in_place_while_its_layer_stays() {
        let layers = Layers::default();
        layers.set_all(vec![edge("after", false, 0.0), edge("target", false, 1.0)]);
        assert!(layers.set(1, edge("target", false, 9.0)));
        assert_eq!(xs(&layers.runs_on()), [9.0]);
        assert_eq!(xs(&layers.order()), [0.0]);
    }

    #[test]
    fn a_connection_that_changes_layer_or_is_unknown_is_left_to_set_all() {
        let layers = Layers::default();
        layers.set_all(vec![edge("depends_on", false, 0.0)]);
        assert!(!layers.set(0, edge("depends_on", true, 0.0)));
        assert!(!layers.set(5, edge("after", false, 0.0)));
        assert_eq!(xs(&layers.order()), [0.0]);
        layers.set_all(vec![edge("depends_on", true, 0.0)]);
        assert_eq!(
            (layers.order().row_count(), layers.down().row_count()),
            (0, 1)
        );
    }
}
