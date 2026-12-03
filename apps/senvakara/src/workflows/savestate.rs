//! How the last save of the open workflow went, in the words the inspector line and the save
//! chip beside the picker show (WF-PROD-19). One value drives both, so they never disagree.

use crate::App;

/// The state of the open workflow on disk compared with what is on the canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SaveState {
    /// What is on screen is what is stored.
    Saved,
    /// A change is waiting for the save timer or is being written.
    Saving,
    /// The last write failed; the text says why, as a sentence.
    Failed(String),
}

/// A shape (the tone) and a word for the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Chip {
    /// "live" | "busy" | "attention", as `StatusMark` knows them.
    pub tone: &'static str,
    pub word: &'static str,
}

impl SaveState {
    /// The line in the workflow panel.
    pub(super) fn line(&self) -> String {
        match self {
            Self::Saved => "Saved on this PC.".to_string(),
            Self::Saving => "Saving...".to_string(),
            Self::Failed(why) => format!("Not saved: {why}"),
        }
    }

    pub(super) fn chip(&self) -> Chip {
        match self {
            Self::Saved => Chip {
                tone: "live",
                word: "Saved",
            },
            Self::Saving => Chip {
                tone: "busy",
                word: "Saving...",
            },
            Self::Failed(_) => Chip {
                tone: "attention",
                word: "Not saved",
            },
        }
    }
}

impl App {
    /// Shows `state` on the chip and in the workflow panel.
    pub(super) fn workflows_set_save(&self, state: &SaveState) {
        let chip = state.chip();
        let line = state.line();
        self.with_view(|v| {
            v.set_save_state(line.into());
            v.set_save_tone(chip.tone.into());
            v.set_save_word(chip.word.into());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_state_has_its_own_shape_and_word() {
        assert_eq!(
            SaveState::Saved.chip(),
            Chip {
                tone: "live",
                word: "Saved"
            }
        );
        assert_eq!(
            SaveState::Saving.chip(),
            Chip {
                tone: "busy",
                word: "Saving..."
            }
        );
        assert_eq!(
            SaveState::Failed("disk full".into()).chip(),
            Chip {
                tone: "attention",
                word: "Not saved"
            }
        );
    }

    #[test]
    fn the_panel_line_keeps_its_old_words_and_names_the_reason() {
        assert_eq!(SaveState::Saved.line(), "Saved on this PC.");
        assert_eq!(SaveState::Saving.line(), "Saving...");
        assert_eq!(
            SaveState::Failed("The disk is full.".into()).line(),
            "Not saved: The disk is full."
        );
    }
}
