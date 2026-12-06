//! The list an empty panel opens to choose what it shows: the choices under their section
//! titles, narrowed by what is typed.
//!
//! Only one list is open at a time, on the workspace tab on screen, so its state lives once in
//! [`super::State`]. A line that can be chosen names a position in the pane's options, so the
//! grouping never changes what a slot's `choice` means.

use std::rc::Rc;

use slint::ComponentHandle;

use crate::launcher::step_among;
use crate::palette::filter_by;
use crate::{App, PanelChoice, Workspaces};

use super::labels::{PanelOption, Section};

/// A line of the list: a section title, or the option at this position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Line {
    Header(Section),
    Choice(usize),
}

/// The open list.
#[derive(Default)]
pub(super) struct Picker {
    /// The slot whose list is open.
    slot: Option<usize>,
    query: String,
    lines: Vec<Line>,
    current: usize,
}

/// The lines for `query`: every section that has a match, under its title, in section order.
/// The section word counts as part of an entry, so "files fed" finds Files: fedora.
pub(super) fn lines(options: &[PanelOption], query: &str) -> Vec<Line> {
    let all: Vec<usize> = (0..options.len()).collect();
    let matched = filter_by(&all, query, |&index| {
        let option = &options[index];
        (option.name.clone(), option.section.word().to_string())
    });
    let mut out = Vec::new();
    for section in Section::ALL {
        let mut titled = false;
        for &index in matched
            .iter()
            .filter(|&&index| options[index].section == section)
        {
            if !titled {
                out.push(Line::Header(section));
                titled = true;
            }
            out.push(Line::Choice(index));
        }
    }
    out
}

/// Move the marked line by `by`, skipping section titles and stopping at both ends.
pub(super) fn step(lines: &[Line], current: usize, by: i32) -> usize {
    let choosable: Vec<bool> = lines
        .iter()
        .map(|line| matches!(line, Line::Choice(_)))
        .collect();
    step_among(&choosable, current, by)
}

/// The line that shows the option at position `choice`.
pub(super) fn line_of(lines: &[Line], choice: usize) -> Option<usize> {
    lines.iter().position(|line| *line == Line::Choice(choice))
}

impl App {
    /// The options and the choice of the slot whose list is open, while that slot is still an
    /// empty panel of the workspace on screen.
    fn picker_source(&self) -> Option<(Vec<PanelOption>, usize)> {
        let slot = self.ws.picker.borrow().slot?;
        let tab = self.workspace_tab()?;
        self.with_workspace(tab, |pane| {
            let slots = pane.slots.borrow();
            let slot = slots.get(slot).filter(|slot| slot.spec.is_none())?;
            Some((pane.options.borrow().clone(), slot.choice))
        })
        .flatten()
    }

    /// Build the lines again and draw them. `mark` picks the marked line from the new lines
    /// and the slot's choice.
    fn picker_fill(&self, mark: impl FnOnce(&[Line], usize, usize) -> usize) {
        let Some((options, choice)) = self.picker_source() else {
            return;
        };
        let (rows, current) = {
            let mut picker = self.ws.picker.borrow_mut();
            picker.lines = lines(&options, &picker.query);
            picker.current = mark(&picker.lines, picker.current, choice);
            let rows: Vec<PanelChoice> = picker
                .lines
                .iter()
                .map(|line| match *line {
                    Line::Header(section) => PanelChoice {
                        header: true,
                        title: section.word().into(),
                        kind: section.kind().into(),
                        label: section.word().into(),
                        chosen: false,
                    },
                    Line::Choice(index) => PanelChoice {
                        header: false,
                        title: options[index].name.as_str().into(),
                        kind: options[index].section.kind().into(),
                        label: options[index].label().into(),
                        chosen: index == choice,
                    },
                })
                .collect();
            (rows, picker.current)
        };
        self.ws.picker_rows.set_vec(rows);
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Workspaces>().set_picker_current(current as i32);
        }
    }

    /// The list of `slot` opens: nothing typed, the slot's choice marked.
    pub(super) fn picker_open(&self, slot: usize) {
        {
            let mut picker = self.ws.picker.borrow_mut();
            picker.slot = Some(slot);
            picker.query.clear();
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Workspaces>().set_picker_query("".into());
        }
        self.picker_fill(|lines, _, choice| {
            line_of(lines, choice).unwrap_or_else(|| step(lines, 0, 0))
        });
    }

    /// The text typed into the list changed: the first match is marked, or the slot's choice
    /// once the text is empty again.
    pub(super) fn picker_edit(&self, text: &str) {
        self.ws.picker.borrow_mut().query = text.to_string();
        let empty = text.trim().is_empty();
        self.picker_fill(|lines, _, choice| {
            empty
                .then(|| line_of(lines, choice))
                .flatten()
                .unwrap_or_else(|| step(lines, 0, 0))
        });
    }

    pub(super) fn picker_move(&self, by: i32) {
        self.picker_fill(|lines, current, _| step(lines, current, by));
    }

    /// The user picked line `row`: it becomes the slot's choice. Add still adds the panel.
    pub(super) fn picker_pick(self: &Rc<Self>, row: usize) {
        let picked = {
            let picker = self.ws.picker.borrow();
            match (picker.slot, picker.lines.get(row)) {
                (Some(slot), Some(Line::Choice(index))) => Some((slot, *index)),
                _ => None,
            }
        };
        let (Some((slot, index)), Some(tab)) = (picked, self.workspace_tab()) else {
            return;
        };
        self.with_workspace(tab, |pane| {
            if let Some(slot) = pane.slots.borrow_mut().get_mut(slot) {
                if slot.spec.is_none() {
                    slot.choice = index;
                }
            }
        });
        self.workspace_publish(tab);
    }

    pub(super) fn picker_closed(&self) {
        *self.ws.picker.borrow_mut() = Picker::default();
    }

    /// The hosts or phones may have changed while the list is open: keep its lines true.
    pub(super) fn picker_refresh(&self) {
        if self.ws.picker.borrow().slot.is_some() {
            self.picker_fill(|lines, current, _| step(lines, current, 0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Shell, Spec};

    fn option(section: Section, name: &str) -> PanelOption {
        PanelOption {
            section,
            name: name.to_string(),
            spec: Spec::Terminal {
                title: name.to_string(),
                shell: Shell::Windows,
            },
        }
    }

    /// PowerShell, then one host with a terminal, files and a desktop, then a phone.
    fn options() -> Vec<PanelOption> {
        vec![
            option(Section::Terminal, "PowerShell"),
            option(Section::Terminal, "SSH to Fedora"),
            option(Section::Files, "Fedora"),
            option(Section::Desktop, "Fedora"),
            option(Section::Screen, "Pixel (This PC > usb)"),
            option(Section::Logcat, "Pixel (This PC > usb)"),
        ]
    }

    #[test]
    fn with_nothing_typed_every_choice_sits_under_its_section_in_order() {
        use Line::{Choice, Header};
        assert_eq!(
            lines(&options(), ""),
            [
                Header(Section::Terminal),
                Choice(0),
                Choice(1),
                Header(Section::Files),
                Choice(2),
                Header(Section::Desktop),
                Choice(3),
                Header(Section::Screen),
                Choice(4),
                Header(Section::Logcat),
                Choice(5),
            ]
        );
    }

    #[test]
    fn a_query_keeps_only_the_sections_that_match() {
        use Line::{Choice, Header};
        assert_eq!(
            lines(&options(), "fedora"),
            [
                Header(Section::Terminal),
                Choice(1),
                Header(Section::Files),
                Choice(2),
                Header(Section::Desktop),
                Choice(3),
            ]
        );
    }

    #[test]
    fn the_section_word_narrows_entries_that_share_a_name() {
        assert_eq!(
            lines(&options(), "files fed"),
            [Line::Header(Section::Files), Line::Choice(2)]
        );
    }

    #[test]
    fn a_query_that_matches_nothing_leaves_no_lines() {
        assert!(lines(&options(), "zzz").is_empty());
        assert_eq!(step(&[], 0, 1), 0);
    }

    #[test]
    fn stepping_skips_section_titles_and_stops_at_both_ends() {
        let lines = lines(&options(), "");
        // From the title at the top to the first choice, and no further up.
        assert_eq!(step(&lines, 0, 0), 1);
        assert_eq!(step(&lines, 1, -1), 1);
        // Over the "Files" title.
        assert_eq!(step(&lines, 2, 1), 4);
        assert_eq!(step(&lines, 4, -1), 2);
        assert_eq!(step(&lines, 10, 1), 10);
    }

    #[test]
    fn the_chosen_option_is_found_wherever_its_section_puts_it() {
        let lines = lines(&options(), "");
        assert_eq!(line_of(&lines, 3), Some(6));
        assert_eq!(line_of(&lines, 9), None);
    }
}
