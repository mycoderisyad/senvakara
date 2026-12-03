//! The log of a run tab: every line the run wrote with the step it belongs to, and the lines on
//! screen, which are all of them or those of the one step the user picked.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use slint::{Model, SharedString, VecModel};

/// The log keeps this many lines; older ones are dropped.
pub const LOG_LIMIT: usize = 2000;

/// Split a chunk of output into lines without their line ends.
pub fn log_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|line| line.trim_end_matches('\r').to_string())
        .collect();
    // A chunk that ends in a line break does not add an empty line.
    if lines.len() > 1 && lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// How many of the oldest lines go when `adding` lines join `have` lines.
pub fn overflow(have: usize, adding: usize, limit: usize) -> usize {
    (have + adding).saturating_sub(limit).min(have)
}

/// Whether a line of step `line` is shown while the log shows `focus` (`None`: every step).
/// Lines about the run as a whole show only with every step.
pub fn shown(focus: Option<usize>, line: Option<usize>) -> bool {
    focus.is_none() || focus == line
}

/// A line of the log and the step it belongs to.
type Line = (Option<usize>, SharedString);

pub struct LogBook {
    /// Most lines kept; older ones are dropped.
    limit: usize,
    all: RefCell<VecDeque<Line>>,
    model: Rc<VecModel<SharedString>>,
    focus: Cell<Option<usize>>,
    max_chars: Cell<usize>,
    /// Bumped when lines arrived: the view scrolls to the end.
    revision: Cell<i32>,
}

impl Default for LogBook {
    fn default() -> Self {
        Self::with_limit(LOG_LIMIT)
    }
}

impl LogBook {
    /// A log that keeps at most `limit` lines.
    pub fn with_limit(limit: usize) -> Self {
        Self {
            limit,
            all: RefCell::default(),
            model: Rc::default(),
            focus: Cell::default(),
            max_chars: Cell::default(),
            revision: Cell::default(),
        }
    }

    pub fn model(&self) -> Rc<VecModel<SharedString>> {
        self.model.clone()
    }

    pub fn focus(&self) -> Option<usize> {
        self.focus.get()
    }

    pub fn max_chars(&self) -> usize {
        self.max_chars.get()
    }

    pub fn revision(&self) -> i32 {
        self.revision.get()
    }

    /// Adds lines at the end; the oldest go past the limit. Only lines of the step on screen
    /// reach the model.
    pub fn add(&self, mut lines: Vec<Line>) {
        if lines.is_empty() {
            return;
        }
        if lines.len() > self.limit {
            lines.drain(..lines.len() - self.limit);
        }
        let focus = self.focus.get();
        {
            let mut all = self.all.borrow_mut();
            for _ in 0..overflow(all.len(), lines.len(), self.limit) {
                if let Some((step, _)) = all.pop_front() {
                    // The model holds the shown lines in the same order: its first one goes too.
                    if shown(focus, step) && self.model.row_count() > 0 {
                        self.model.remove(0);
                    }
                }
            }
            all.extend(lines.iter().cloned());
        }
        let new: Vec<SharedString> = lines
            .into_iter()
            .filter(|(step, _)| shown(focus, *step))
            .map(|(_, text)| text)
            .collect();
        self.show(new);
    }

    /// Shows the lines of `focus` only, or every line for `None`.
    pub fn set_focus(&self, focus: Option<usize>) {
        self.focus.set(focus);
        let lines: Vec<SharedString> = self
            .all
            .borrow()
            .iter()
            .filter(|(step, _)| shown(focus, *step))
            .map(|(_, text)| text.clone())
            .collect();
        self.model.set_vec(Vec::new());
        self.max_chars.set(0);
        self.show(lines);
        self.revision.set(self.revision.get().wrapping_add(1));
    }

    /// Forgets every line (a past run's log is read again for another step).
    pub fn clear(&self) {
        self.all.borrow_mut().clear();
        self.model.set_vec(Vec::new());
        self.max_chars.set(0);
    }

    fn show(&self, lines: Vec<SharedString>) {
        if lines.is_empty() {
            return;
        }
        let longest = lines
            .iter()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0);
        self.max_chars.set(self.max_chars.get().max(longest));
        self.model.extend(lines);
        self.revision.set(self.revision.get().wrapping_add(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_split_into_lines() {
        assert_eq!(log_lines("one"), ["one"]);
        assert_eq!(log_lines("one\r\n"), ["one"]);
        assert_eq!(log_lines("one\ntwo\n"), ["one", "two"]);
        assert_eq!(log_lines("one\n\ntwo"), ["one", "", "two"]);
        assert_eq!(log_lines(""), [""]);
    }

    #[test]
    fn the_log_drops_its_oldest_lines() {
        assert_eq!(overflow(10, 5, LOG_LIMIT), 0);
        assert_eq!(overflow(1999, 1, LOG_LIMIT), 0);
        assert_eq!(overflow(2000, 1, LOG_LIMIT), 1);
        assert_eq!(overflow(1990, 30, LOG_LIMIT), 20);
        assert_eq!(overflow(5, 2000, LOG_LIMIT), 5);
    }

    #[test]
    fn a_picked_step_shows_only_its_own_lines() {
        assert!(shown(None, Some(2)) && shown(None, None));
        assert!(shown(Some(2), Some(2)));
        assert!(!shown(Some(2), Some(1)));
        // A line about the whole run belongs to no step.
        assert!(!shown(Some(2), None));
    }

    #[test]
    fn picking_a_step_rebuilds_the_lines_on_screen_and_new_ones_follow_it() {
        let book = LogBook::default();
        book.add(vec![
            (Some(0), "a".into()),
            (Some(1), "b".into()),
            (None, "end".into()),
        ]);
        assert_eq!(book.model().row_count(), 3);
        book.set_focus(Some(1));
        assert_eq!(book.model().row_data(0).as_deref(), Some("b"));
        assert_eq!(book.model().row_count(), 1);
        book.add(vec![(Some(0), "c".into()), (Some(1), "dd".into())]);
        assert_eq!(book.model().row_count(), 2);
        assert_eq!(book.max_chars(), 2);
        book.set_focus(None);
        assert_eq!(book.model().row_count(), 5);
    }
}
