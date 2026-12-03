//! Undo and redo for the canvas: a stack of whole-graph snapshots. Pure, so
//! the canvas only asks it what to show next. Moving or zooming the view is
//! not an edit: it never makes a step, and undo or redo leave the view where
//! the user has it.

use crate::graph::Workflow;
use std::collections::VecDeque;

/// Undo steps kept; the oldest is dropped first.
pub const MAX_HISTORY_STEPS: usize = 100;

/// The edits of one open workflow.
#[derive(Debug, Clone)]
pub struct History {
    /// Graphs before the current one, oldest first.
    past: VecDeque<Workflow>,
    current: Workflow,
    /// Graphs undone, the next redo last.
    future: Vec<Workflow>,
    /// The key of the step the last record made or joined.
    key: Option<String>,
}

impl History {
    /// A history that starts at `initial`, with nothing to undo.
    pub fn new(initial: Workflow) -> Self {
        Self {
            past: VecDeque::new(),
            current: initial,
            future: Vec::new(),
            key: None,
        }
    }

    /// Starts over at `initial`, for example after another workflow opens.
    pub fn reset(&mut self, initial: Workflow) {
        *self = Self::new(initial);
    }

    /// Notes that the graph is now `next`. A graph that differs only in the
    /// view changes nothing here. Otherwise it becomes a new step and the
    /// redo side is cleared. With `Some(key)`, a record right after another
    /// with the same key joins that step, so a drag or a typed word undoes in
    /// one go.
    pub fn record(&mut self, next: &Workflow, key: Option<&str>) {
        if same_graph(&self.current, next) {
            self.current.viewport = next.viewport;
            return;
        }
        if key.is_some() && self.key.as_deref() == key {
            self.current = next.clone();
        } else {
            let before = std::mem::replace(&mut self.current, next.clone());
            self.past.push_back(before);
            if self.past.len() > MAX_HISTORY_STEPS {
                self.past.pop_front();
            }
        }
        self.key = key.map(str::to_owned);
        self.future.clear();
    }

    /// Steps back and returns the graph to show, or `None` at the start. The
    /// graph carries the view of the one being left.
    pub fn undo(&mut self) -> Option<&Workflow> {
        let mut target = self.past.pop_back()?;
        target.viewport = self.current.viewport;
        let left = std::mem::replace(&mut self.current, target);
        self.future.push(left);
        self.key = None;
        Some(&self.current)
    }

    /// Steps forward again after an undo; the counterpart of [`undo`].
    ///
    /// [`undo`]: History::undo
    pub fn redo(&mut self) -> Option<&Workflow> {
        let mut target = self.future.pop()?;
        target.viewport = self.current.viewport;
        let left = std::mem::replace(&mut self.current, target);
        self.past.push_back(left);
        self.key = None;
        Some(&self.current)
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }
}

/// Whether two graphs are the same apart from the view. The pattern names
/// every field, so a field added to [`Workflow`] fails to compile here until
/// it is compared too.
fn same_graph(a: &Workflow, b: &Workflow) -> bool {
    let Workflow {
        version,
        nodes,
        edges,
        permissions,
        viewport: _,
        groups,
    } = a;
    *version == b.version
        && *nodes == b.nodes
        && *edges == b.edges
        && *permissions == b.permissions
        && *groups == b.groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Node, Viewport};

    /// A graph with `n` nodes, so graphs with different `n` differ.
    fn graph(n: usize) -> Workflow {
        Workflow {
            nodes: (0..n)
                .map(|i| Node {
                    id: format!("n{i}"),
                    ..Node::default()
                })
                .collect(),
            ..Workflow::default()
        }
    }

    fn moved(mut wf: Workflow, x: f32) -> Workflow {
        wf.viewport = Viewport {
            x,
            y: 0.0,
            zoom: 2.0,
        };
        wf
    }

    #[test]
    fn a_hundred_edits_undo_and_redo_back_and_forth() {
        let mut history = History::new(graph(0));
        for n in 1..=100 {
            history.record(&graph(n), None);
        }
        assert!(history.can_undo() && !history.can_redo());
        for n in (0..100).rev() {
            assert_eq!(history.undo().unwrap().nodes.len(), n);
        }
        assert!(!history.can_undo() && history.can_redo());
        assert!(history.undo().is_none());
        for n in 1..=100 {
            assert_eq!(history.redo().unwrap().nodes.len(), n);
        }
        assert!(history.redo().is_none());
        assert!(history.can_undo() && !history.can_redo());
    }

    #[test]
    fn records_with_the_same_key_join_one_step() {
        let mut history = History::new(graph(0));
        for n in 1..=5 {
            history.record(&graph(n), Some("drag"));
        }
        assert_eq!(history.undo().unwrap().nodes.len(), 0);
        assert!(!history.can_undo());
        assert_eq!(history.redo().unwrap().nodes.len(), 5);
    }

    #[test]
    fn a_different_key_or_no_key_starts_a_new_step() {
        let mut history = History::new(graph(0));
        history.record(&graph(1), Some("drag"));
        history.record(&graph(2), Some("type"));
        history.record(&graph(3), None);
        history.record(&graph(4), None);
        history.record(&graph(5), Some("drag"));
        let sizes: Vec<usize> =
            std::iter::from_fn(|| history.undo().map(|g| g.nodes.len())).collect();
        assert_eq!(sizes, [4, 3, 2, 1, 0]);
    }

    #[test]
    fn a_key_does_not_join_across_an_undo() {
        let mut history = History::new(graph(0));
        history.record(&graph(1), Some("drag"));
        history.record(&graph(2), None);
        history.undo();
        history.record(&graph(3), Some("drag"));
        history.record(&graph(4), Some("drag"));
        assert_eq!(history.undo().unwrap().nodes.len(), 1);
        assert_eq!(history.undo().unwrap().nodes.len(), 0);
    }

    #[test]
    fn only_the_last_hundred_steps_are_kept() {
        let mut history = History::new(graph(0));
        for n in 1..=130 {
            history.record(&graph(n), None);
        }
        let mut steps = 0;
        let mut last = 130;
        while let Some(wf) = history.undo() {
            last = wf.nodes.len();
            steps += 1;
        }
        assert_eq!(steps, MAX_HISTORY_STEPS);
        // The oldest 30 are gone: the furthest back is the graph of step 30.
        assert_eq!(last, 30);
    }

    #[test]
    fn a_new_record_clears_what_could_be_redone() {
        let mut history = History::new(graph(0));
        history.record(&graph(1), None);
        history.record(&graph(2), None);
        history.undo();
        assert!(history.can_redo());
        history.record(&graph(7), None);
        assert!(!history.can_redo());
        assert!(history.redo().is_none());
        assert_eq!(history.undo().unwrap().nodes.len(), 1);
    }

    #[test]
    fn recording_the_same_graph_changes_nothing() {
        let mut history = History::new(graph(2));
        history.record(&graph(2), None);
        assert!(!history.can_undo());
        history.record(&graph(3), None);
        history.undo();
        history.record(&graph(2), None);
        assert!(history.can_redo(), "a no-op record must keep the redo side");
    }

    #[test]
    fn a_change_of_view_alone_is_not_a_step() {
        let mut history = History::new(graph(1));
        history.record(&moved(graph(1), 40.0), None);
        history.record(&moved(graph(1), 90.0), Some("pan"));
        assert!(!history.can_undo());

        history.record(&graph(2), None);
        history.undo();
        history.record(&moved(graph(1), 5.0), None);
        assert!(history.can_redo(), "panning must not drop the redo side");
    }

    #[test]
    fn undo_and_redo_keep_the_view_the_user_has() {
        let mut history = History::new(graph(1));
        history.record(&graph(2), None);
        // The user pans, then edits again at the new view.
        history.record(&moved(graph(3), 50.0), None);
        // Then pans once more without recording an edit.
        history.record(&moved(graph(3), 80.0), None);

        let back = history.undo().unwrap();
        assert_eq!(back.nodes.len(), 2);
        assert_eq!(back.viewport.x, 80.0);
        let again = history.undo().unwrap();
        assert_eq!(again.nodes.len(), 1);
        assert_eq!(again.viewport.x, 80.0);
        let forward = history.redo().unwrap();
        assert_eq!(forward.nodes.len(), 2);
        assert_eq!(forward.viewport.x, 80.0);
    }

    #[test]
    fn reset_forgets_everything() {
        let mut history = History::new(graph(0));
        history.record(&graph(1), None);
        history.undo();
        history.reset(graph(9));
        assert!(!history.can_undo() && !history.can_redo());
        history.record(&graph(10), None);
        assert_eq!(history.undo().unwrap().nodes.len(), 9);
    }
}
