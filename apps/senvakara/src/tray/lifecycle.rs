//! What closing, opening and quitting do to the window, decided without a window: the setting
//! "Keep running in the tray" and whether the window is hidden now.

/// What the app does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Effect {
    /// Take the window off the screen; the app keeps running behind its tray icon.
    Hide,
    /// Put the hidden window back, in front.
    Show,
    /// The window is on screen already: only bring it to the front.
    Raise,
    /// End the app.
    Quit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Lifecycle {
    /// "Keep running in the tray" is on and the tray icon exists.
    keep: bool,
    hidden: bool,
    quitting: bool,
}

impl Lifecycle {
    pub(super) fn hidden(self) -> bool {
        self.hidden
    }

    /// The user closed the window.
    pub(super) fn close_requested(&mut self) -> Option<Effect> {
        if self.quitting || self.hidden {
            return None;
        }
        if self.keep {
            self.hidden = true;
            Some(Effect::Hide)
        } else {
            self.quitting = true;
            Some(Effect::Quit)
        }
    }

    /// Open from the tray, a click on a notification, or a second launch.
    pub(super) fn open(&mut self) -> Option<Effect> {
        if self.quitting {
            return None;
        }
        if std::mem::take(&mut self.hidden) {
            Some(Effect::Show)
        } else {
            Some(Effect::Raise)
        }
    }

    /// Quit from the tray menu.
    pub(super) fn quit(&mut self) -> Option<Effect> {
        (!std::mem::replace(&mut self.quitting, true)).then_some(Effect::Quit)
    }

    /// The setting changed, or the tray icon could not be made (then `keep` is false). A
    /// window that is hidden when the tray goes away comes back: nothing else could open it.
    pub(super) fn set_keep(&mut self, keep: bool) -> Option<Effect> {
        self.keep = keep;
        (!keep && !self.quitting && std::mem::take(&mut self.hidden)).then_some(Effect::Show)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept() -> Lifecycle {
        let mut life = Lifecycle::default();
        assert_eq!(life.set_keep(true), None);
        life
    }

    #[test]
    fn closing_ends_the_app_while_the_setting_is_off() {
        let mut life = Lifecycle::default();
        assert_eq!(life.close_requested(), Some(Effect::Quit));
        assert!(!life.hidden());
        // The app is on its way out: nothing brings the window back or quits twice.
        assert_eq!(life.close_requested(), None);
        assert_eq!(life.open(), None);
        assert_eq!(life.quit(), None);
    }

    #[test]
    fn closing_hides_the_window_once_while_the_setting_is_on() {
        let mut life = kept();
        assert_eq!(life.close_requested(), Some(Effect::Hide));
        assert!(life.hidden());
        assert_eq!(
            life.close_requested(),
            None,
            "a hidden window is not hidden again"
        );
    }

    #[test]
    fn opening_shows_a_hidden_window_once_and_then_only_raises_it() {
        let mut life = kept();
        assert_eq!(life.open(), Some(Effect::Raise));
        life.close_requested();
        assert_eq!(life.open(), Some(Effect::Show));
        assert!(!life.hidden());
        assert_eq!(life.open(), Some(Effect::Raise));
        assert_eq!(life.close_requested(), Some(Effect::Hide));
    }

    #[test]
    fn quit_ends_the_app_once_also_from_a_hidden_window() {
        let mut life = kept();
        life.close_requested();
        assert_eq!(life.quit(), Some(Effect::Quit));
        assert_eq!(life.quit(), None);
        assert_eq!(life.open(), None);
        assert_eq!(life.set_keep(false), None);
    }

    #[test]
    fn a_hidden_window_comes_back_when_the_tray_goes_away() {
        let mut life = kept();
        life.close_requested();
        assert_eq!(life.set_keep(false), Some(Effect::Show));
        assert!(!life.hidden());
        assert_eq!(life.close_requested(), Some(Effect::Quit));
    }
}
