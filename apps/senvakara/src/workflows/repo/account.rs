//! The GitHub account in the Repository section of a repository node (ADR-032, point 2): the
//! one place that knows whether Senvakara is signed in to GitHub, waits for a sign-in, and lists
//! the repositories the signed-in account reaches. Everything here is the wording, the rules and
//! the state; the handlers that call the backend are in `handlers` and, for the repository list,
//! in `picker`.
//!
//! Signing in is GitHub's device flow: the backend returns a code, the user enters it on
//! github.com, and the UI asks every few seconds whether that happened. The wait between asks
//! is the UI's: one single-shot timer, armed again after each answer, running only while the
//! sign-in is shown and the Workflows section is on screen. One GitHub account is kept; the
//! state holds an `Option` where several accounts would hold a list, and the account block
//! reads only through [`State::signed_in`] and [`State::id`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use chrono::TimeZone;
use senvakara_app::{GithubAccountView, GithubRepoChoice, GithubSignIn};
use slint::{SharedString, VecModel};

mod handlers;
mod picker;
#[cfg(test)]
mod tests;

/// What the block says to someone who is signed out and can sign in.
const SIGN_IN_LEAD: &str =
    "Sign in to GitHub to let Senvakara read this repository and add a read-only deploy key.";
/// What the block says when this build has no GitHub App to sign in with.
const NOT_SET_UP_LEAD: &str = "GitHub sign-in is not set up in this build. Store a personal access token in this node's settings below instead.";
/// The same, for a node that already has its token.
const NOT_SET_UP_WITH_TOKEN: &str =
    "GitHub sign-in is not set up in this build. This node uses its personal access token.";
const TOKEN_LINE: &str = "This node uses its personal access token instead of the account.";
const INSTALL_NOTE: &str = "The GitHub App only sees repositories it is installed on.";
const LEFT_NOTE: &str = "Sign-in was cancelled because you left this section.";
const EXPIRED_NOTE: &str =
    "The GitHub code expired before it was entered. Press Sign in with GitHub to get a new one.";
const COPY_FAILED: &str = "Could not copy the code. Select it and press Ctrl+C.";
const SIGN_OUT_BODY: &str = "The saved sign-in is removed from this PC. To revoke it on GitHub, open Settings > Applications > Authorized GitHub Apps.";
/// Polls never come faster than this, whatever the backend says.
const LEAST_WAIT: Duration = Duration::from_secs(1);

/// Which of the four things the account block shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// Signed out; the sign-in button is offered.
    SignedOut,
    /// Signed out and this build cannot sign in: a personal access token is the way.
    NotSetUp,
    /// The code is shown and the UI waits for the user to enter it on GitHub.
    SigningIn,
    SignedIn,
}

impl Block {
    /// The word the `.slint` file switches on.
    fn word(self) -> &'static str {
        match self {
            Block::SignedOut => "out",
            Block::NotSetUp => "unavailable",
            Block::SigningIn => "signing",
            Block::SignedIn => "in",
        }
    }
}

/// The block for what is known now.
pub fn block_of(available: bool, signed_in: bool, signing_in: bool) -> Block {
    if signing_in {
        Block::SigningIn
    } else if signed_in {
        Block::SignedIn
    } else if available {
        Block::SignedOut
    } else {
        Block::NotSetUp
    }
}

/// The repository list of the signed-in account, as the picker shows it.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Picker {
    #[default]
    Closed,
    Loading,
    Failed(String),
    Ready(Vec<GithubRepoChoice>),
}

/// The sign-in being waited for.
struct Flow {
    id: String,
    code: String,
    uri: String,
    started: Instant,
    expires: Duration,
}

impl Flow {
    fn new(sign_in: GithubSignIn) -> Self {
        Self {
            id: sign_in.id,
            code: sign_in.user_code,
            uri: sign_in.verification_uri,
            started: Instant::now(),
            expires: Duration::from_secs(sign_in.expires_in_secs),
        }
    }

    fn remaining(&self) -> Duration {
        self.expires.saturating_sub(self.started.elapsed())
    }
}

/// Everything the GitHub account block remembers.
#[derive(Default)]
pub struct State {
    /// Whether this build can sign in; read when the section opens.
    available: Cell<bool>,
    account: RefCell<Option<GithubAccountView>>,
    flow: RefCell<Option<Flow>>,
    /// The call that asks GitHub for a code is running.
    starting: Cell<bool>,
    /// A poll is running: never two at once.
    polling: Cell<bool>,
    /// The code was copied (the button says so until the sign-in ends).
    copied: Cell<bool>,
    /// Bumped whenever a sign-in ends or is replaced, so the answer of a start that was
    /// cancelled meanwhile is recognised and dropped.
    epoch: Cell<u64>,
    /// Why the last step failed, or that a sign-in was cancelled.
    note: RefCell<String>,
    picker: RefCell<Picker>,
    /// The picker's entries after its prompt.
    choices: Rc<VecModel<SharedString>>,
    /// The one timer of the sign-in: single-shot, armed again after each answer.
    timer: slint::Timer,
}

impl State {
    /// Whether a GitHub account is signed in.
    pub fn signed_in(&self) -> bool {
        self.account.borrow().is_some()
    }

    /// The id of the signed-in account, which answers asked with it are keyed by.
    pub fn id(&self) -> Option<String> {
        self.account.borrow().as_ref().map(|a| a.id.clone())
    }

    /// A sign-in is being started or waited for.
    fn is_waiting(&self) -> bool {
        self.starting.get() || self.flow.borrow().is_some()
    }
}

/// What the block is told, to be worded by [`view_of`].
pub struct Facts<'a> {
    pub available: bool,
    pub account: Option<&'a GithubAccountView>,
    /// The code shown and how long it still counts.
    pub waiting: Option<(&'a str, Duration)>,
    pub starting: bool,
    /// The selected node has a personal access token stored.
    pub uses_token: bool,
    pub note: &'a str,
    pub copied: bool,
    pub picker: &'a Picker,
}

/// The block as plain text, one field per property of the `.slint` global.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct View {
    pub block: &'static str,
    pub lead: String,
    pub starting: bool,
    pub code: String,
    pub waiting: String,
    pub copied: bool,
    pub signed_in: String,
    pub can_install: bool,
    pub install_note: &'static str,
    pub token_line: String,
    pub note: String,
    pub listing: bool,
    pub list_text: String,
}

/// The words of the block for `facts`.
pub fn view_of(facts: &Facts<'_>) -> View {
    let block = block_of(
        facts.available,
        facts.account.is_some(),
        facts.waiting.is_some(),
    );
    let lead = match block {
        Block::SignedOut => SIGN_IN_LEAD,
        Block::NotSetUp if facts.uses_token => NOT_SET_UP_WITH_TOKEN,
        Block::NotSetUp => NOT_SET_UP_LEAD,
        Block::SigningIn | Block::SignedIn => "",
    };
    // The unavailable sentence already says the token is used.
    let token_line = match block {
        Block::NotSetUp => "",
        _ if facts.uses_token => TOKEN_LINE,
        _ => "",
    };
    let mut view = View {
        block: block.word(),
        lead: lead.into(),
        starting: facts.starting,
        token_line: token_line.into(),
        note: facts.note.into(),
        copied: facts.copied,
        listing: facts.picker == &Picker::Loading,
        list_text: picker_text(facts.picker),
        ..View::default()
    };
    if let Some((code, remaining)) = facts.waiting {
        view.code = code.into();
        view.waiting = waiting_text(remaining);
    }
    if let Some(account) = facts.account {
        let until = account.signed_in_until.and_then(date_text);
        view.signed_in = signed_in_text(&account.login, until.as_deref());
        view.can_install = account.install_url.is_some();
        view.install_note = INSTALL_NOTE;
    }
    view
}

/// "Signed in as octocat until 2027-05-01"; without a date when none is known.
pub fn signed_in_text(login: &str, until: Option<&str>) -> String {
    match until {
        Some(date) => format!("Signed in as {login} until {date}"),
        None => format!("Signed in as {login}"),
    }
}

/// "Enter this code on GitHub, then approve. Waiting... (expires in 14 min)".
pub fn waiting_text(remaining: Duration) -> String {
    let secs = remaining.as_secs();
    let expires = if secs < 60 {
        "expires in under 1 min".to_string()
    } else {
        format!("expires in {} min", secs.div_ceil(60))
    };
    format!("Enter this code on GitHub, then approve. Waiting... ({expires})")
}

/// The local date of a UNIX time, "2027-05-01"; `None` for a time that is zero or out of range.
pub fn date_text(secs: u64) -> Option<String> {
    date_in(secs, &chrono::Local)
}

fn date_in<Zone: TimeZone>(secs: u64, zone: &Zone) -> Option<String>
where
    Zone::Offset: std::fmt::Display,
{
    let secs = i64::try_from(secs).ok().filter(|secs| *secs > 0)?;
    let time = chrono::DateTime::from_timestamp(secs, 0)?;
    Some(time.with_timezone(zone).format("%Y-%m-%d").to_string())
}

/// What to do after a poll that found the user had not entered the code yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Ask again after this long: the backend's interval, never less, and not past expiry.
    Wait(Duration),
    Expired,
}

/// The next step once `elapsed` of the code's `expires` have passed and the backend asked for
/// `interval_secs` between polls.
pub fn after_answer(interval_secs: u64, elapsed: Duration, expires: Duration) -> Next {
    let remaining = expires.saturating_sub(elapsed);
    if remaining.is_zero() {
        return Next::Expired;
    }
    Next::Wait(
        Duration::from_secs(interval_secs)
            .max(LEAST_WAIT)
            .min(remaining),
    )
}

/// What the timer does when it fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    Poll,
    Expired,
    /// The Workflows section is not on screen: cancel instead of asking.
    LeftScreen,
}

/// Whether to poll now, or end the sign-in.
pub fn on_tick(elapsed: Duration, expires: Duration, on_screen: bool) -> Tick {
    if !on_screen {
        Tick::LeftScreen
    } else if elapsed >= expires {
        Tick::Expired
    } else {
        Tick::Poll
    }
}

/// The sentence under the picker: loading, why it failed, or that nothing is installed.
pub fn picker_text(picker: &Picker) -> String {
    match picker {
        Picker::Closed => String::new(),
        Picker::Loading => "Loading the repositories the GitHub App can see...".into(),
        Picker::Failed(message) => message.clone(),
        Picker::Ready(choices) if choices.is_empty() => {
            "The GitHub App is not installed on any repository yet. Use Install on repositories first, then choose again.".into()
        }
        Picker::Ready(_) => String::new(),
    }
}

/// The picker's entries: its prompt, then each repository (private ones say so).
pub fn choice_names(choices: &[GithubRepoChoice]) -> Vec<String> {
    let mut names = vec![format!("Choose a repository ({} available)", choices.len())];
    names.extend(choices.iter().map(|choice| {
        if choice.private {
            format!("{} (private)", choice.full_name)
        } else {
            choice.full_name.clone()
        }
    }));
    names
}

/// The repository behind entry `index` of [`choice_names`]; the prompt (0) is none.
pub fn chosen(choices: &[GithubRepoChoice], index: usize) -> Option<&GithubRepoChoice> {
    choices.get(index.checked_sub(1)?)
}

/// The branch to set after a repository was chosen: its default branch, but only while the
/// node's branch is empty or still the module's own default (`main`), so a branch the user
/// typed stays.
pub fn branch_after_pick(current: &str, module_default: &str, chosen: &str) -> Option<String> {
    let (current, chosen) = (current.trim(), chosen.trim());
    let untouched = current.is_empty() || current == module_default;
    (untouched && !chosen.is_empty() && current != chosen).then(|| chosen.to_string())
}
