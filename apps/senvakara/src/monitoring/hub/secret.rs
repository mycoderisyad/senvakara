//! A secret of the hub that is shown once: the token and the ping URL of a heartbeat check, or
//! the upload token of a project's source maps.
//!
//! The hub keeps only a hash of such a token, so it cannot be shown again. The dialog's lines
//! hold it while the dialog is open; closing it empties the lines and overwrites the copies
//! held here for "Copy". Nothing of it is logged, kept in a sentence or written to disk.

use std::cell::RefCell;
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{App, HubSecretLine, MonHub, Monitoring};

/// One value between its arrival and the close of the dialog. It has no `Debug`, and its
/// bytes are overwritten when it is dropped (best effort: the copy the dialog shows is
/// Slint's until the lines are emptied).
struct Held {
    label: String,
    value: Vec<u8>,
}

impl Held {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.value).into_owned()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.value.fill(0);
    }
}

/// What the dialog shows now.
#[derive(Default)]
pub(super) struct Shown {
    held: RefCell<Vec<Held>>,
    line_model: Rc<VecModel<HubSecretLine>>,
}

/// "Copied the ping URL.": a label begins with an ordinary word ("Token", "Ping URL"), which
/// is written in lower case inside the sentence.
fn copied_text(label: &str) -> String {
    let mut chars = label.chars();
    let first = chars.next().map(|c| c.to_ascii_lowercase());
    let label: String = first.into_iter().chain(chars).collect();
    format!("Copied the {label}.")
}

impl App {
    pub(super) fn monitoring_secret_models(&self, view: &MonHub) {
        view.set_secret_lines(ModelRc::from(self.mon.hub.secret.line_model.clone()));
    }

    /// Show `lines` (label and value) once, under `title`, with `what` saying where they
    /// are used and that they cannot be shown again.
    pub(in crate::monitoring) fn monitoring_secret_show(
        &self,
        title: &str,
        what: &str,
        lines: Vec<(&str, String)>,
    ) {
        let shown = &self.mon.hub.secret;
        let Some(ui) = self.ui.upgrade() else { return };
        let rows: Vec<HubSecretLine> = lines
            .iter()
            .map(|(label, value)| HubSecretLine {
                label: (*label).into(),
                value: value.as_str().into(),
            })
            .collect();
        *shown.held.borrow_mut() = lines
            .into_iter()
            .map(|(label, value)| Held {
                label: label.to_string(),
                value: value.into_bytes(),
            })
            .collect();
        shown.line_model.set_vec(rows);
        let view = ui.global::<MonHub>();
        view.set_secret_title(title.into());
        view.set_secret_what(what.into());
        view.set_secret_copied("".into());
        ui.global::<Monitoring>().set_dialog("hub-secret".into());
    }

    /// "Copy" beside a line: put its value on the clipboard.
    pub(super) fn monitoring_secret_copy(&self, index: i32) {
        let Some(ui) = self.ui.upgrade() else { return };
        let held = self.mon.hub.secret.held.borrow();
        let Some(line) = usize::try_from(index)
            .ok()
            .and_then(|index| held.get(index))
        else {
            return;
        };
        let copied = arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(line.text()))
            .is_ok();
        let said = if copied {
            copied_text(&line.label)
        } else {
            "The clipboard could not be reached. Select the text and copy it by hand.".to_string()
        };
        ui.global::<MonHub>().set_secret_copied(said.into());
    }

    /// The dialog closed: the lines are emptied and the held copies overwritten.
    pub(super) fn monitoring_secret_closed(&self) {
        let shown = &self.mon.hub.secret;
        if shown.held.borrow().is_empty() {
            return;
        }
        shown.held.borrow_mut().clear();
        shown.line_model.set_vec(Vec::new());
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<MonHub>().set_secret_copied("".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_copied_is_named_in_a_sentence() {
        assert_eq!(copied_text("Token"), "Copied the token.");
        assert_eq!(copied_text("Ping URL"), "Copied the ping URL.");
    }

    #[test]
    fn a_held_value_is_handed_out_whole() {
        let held = Held {
            label: "Token".into(),
            value: b"abc123".to_vec(),
        };
        assert_eq!(held.text(), "abc123");
    }
}
