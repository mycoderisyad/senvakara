//! The handlers of the GitHub account block: signing in (start, the timer, each poll), signing
//! out, the repository list, and filling the block. The rules and wording are pure, in the
//! parent module.

use std::rc::Rc;
use std::time::Duration;

use senvakara_app::workflow::Node;
use senvakara_app::{CmdResult, GithubAccountView, GithubSignIn, GithubSignInPoll};
use slint::ComponentHandle;

use crate::confirm::{Pending, Question};
use crate::{App, GithubAccount};

use super::super::has_token;
use super::{
    after_answer, on_tick, view_of, Facts, Flow, Next, Picker, Tick, COPY_FAILED, EXPIRED_NOTE,
    LEFT_NOTE, SIGN_OUT_BODY,
};

/// A poll that found its answer still running waits this long before asking again.
const BUSY_RETRY: Duration = Duration::from_secs(1);

impl App {
    /// Binds the block's callbacks. Called once, when the window is built.
    pub(in crate::workflows) fn workflows_account_init(self: &Rc<Self>, ui: &crate::MainWindow) {
        let view = ui.global::<GithubAccount>();
        view.set_choices(self.wf.account.choices.clone().into());
        macro_rules! wire {
            ($on:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = self.clone();
                view.$on(move |$($arg),*| $body);
            }};
        }
        wire!(on_sign_in, |app| app.workflows_account_start());
        wire!(on_cancel, |app| app.workflows_account_stop(None));
        wire!(on_copy_code, |app| app.workflows_account_copy());
        wire!(on_open_github, |app| app.workflows_account_open_code_page());
        wire!(on_install, |app| app.workflows_account_open_install_page());
        wire!(on_sign_out, |app| app.workflows_account_sign_out_ask());
        wire!(on_list_repositories, |app| app.workflows_account_list());
        wire!(on_repository_picked, |app, index| app
            .workflows_account_pick(index));
    }

    /// The Workflows section was opened: read whether a GitHub account is signed in (a database
    /// read, no network).
    pub(in crate::workflows) fn workflows_account_opened(self: &Rc<Self>) {
        let state = &self.wf.account;
        state.available.set(self.backend.github_signin_available());
        match self.backend.github_account() {
            Ok(account) => self.workflows_account_set(account),
            Err(error) => *state.note.borrow_mut() = error.message,
        }
    }

    /// Another workflow was opened: a sign-in being waited for ends, quietly.
    pub(in crate::workflows) fn workflows_account_leave(self: &Rc<Self>) {
        if self.wf.account.is_waiting() {
            self.workflows_account_stop(None);
        }
    }

    /// The section, the tab in front or the window changed: a sign-in does not wait while
    /// Workflows is off screen, and says so when the user comes back.
    pub(in crate::workflows) fn workflows_account_screen(self: &Rc<Self>) {
        if self.wf.account.is_waiting() && !self.workflows_on_screen() {
            self.workflows_account_stop(Some(LEFT_NOTE.into()));
        }
    }

    /// Fills the block for the selected repository `node`.
    pub(in crate::workflows) fn workflows_account_fill(&self, node: &Node) {
        self.workflows_account_publish(has_token(node));
    }

    /// Fills the block again for the selected node, after the state changed.
    pub(super) fn workflows_account_show(&self) {
        let uses_token = {
            let selected = self.workflows_selected();
            let open = self.wf.open.borrow();
            open.as_ref()
                .and_then(|o| o.graph.node(&selected))
                .is_some_and(has_token)
        };
        self.workflows_account_publish(uses_token);
    }

    fn workflows_account_publish(&self, uses_token: bool) {
        let state = &self.wf.account;
        let view = {
            let account = state.account.borrow();
            let flow = state.flow.borrow();
            let picker = state.picker.borrow();
            let note = state.note.borrow();
            view_of(&Facts {
                available: state.available.get(),
                account: account.as_ref(),
                waiting: flow.as_ref().map(|f| (f.code.as_str(), f.remaining())),
                starting: state.starting.get(),
                uses_token,
                note: &note,
                copied: state.copied.get(),
                picker: &picker,
            })
        };
        let Some(ui) = self.ui.upgrade() else { return };
        let v = ui.global::<GithubAccount>();
        v.set_block(view.block.into());
        v.set_lead(view.lead.into());
        v.set_starting(view.starting);
        v.set_code(view.code.into());
        v.set_waiting(view.waiting.into());
        v.set_copied(view.copied);
        v.set_signed_in_text(view.signed_in.into());
        v.set_can_install(view.can_install);
        v.set_install_note(view.install_note.into());
        v.set_token_line(view.token_line.into());
        v.set_note(view.note.into());
        v.set_listing(view.listing);
        v.set_list_text(view.list_text.into());
    }

    /// The account the database holds: remember it, and when it is not the one answers were
    /// asked with, drop those answers and the repository list.
    fn workflows_account_set(&self, account: Option<GithubAccountView>) {
        let state = &self.wf.account;
        let before = state.id();
        *state.account.borrow_mut() = account;
        if before != state.id() {
            *state.picker.borrow_mut() = Picker::Closed;
            state.choices.set_vec(Vec::new());
            self.workflows_repo_forget_stale();
        }
    }

    /// "Sign in with GitHub": asks the backend for a code. The browser is not opened; the user
    /// presses Open GitHub.
    fn workflows_account_start(self: &Rc<Self>) {
        let state = &self.wf.account;
        if !state.available.get() || state.is_waiting() || state.signed_in() {
            return;
        }
        state.starting.set(true);
        state.copied.set(false);
        state.note.borrow_mut().clear();
        let epoch = state.epoch.get();
        self.workflows_account_show();
        let backend = self.backend.clone();
        self.run(
            async move { backend.github_signin_start().await },
            move |app, result| app.workflows_account_started(epoch, result),
        );
    }

    /// The code arrived. A start that was cancelled or replaced meanwhile is dropped, and the
    /// backend is told to forget it.
    fn workflows_account_started(self: &Rc<Self>, epoch: u64, result: CmdResult<GithubSignIn>) {
        let state = &self.wf.account;
        if state.epoch.get() != epoch {
            if let Ok(sign_in) = result {
                self.workflows_account_drop(sign_in.id);
            }
            return;
        }
        state.starting.set(false);
        match result {
            Ok(sign_in) => {
                let wait = after_answer(
                    sign_in.interval_secs,
                    Duration::ZERO,
                    Duration::from_secs(sign_in.expires_in_secs),
                );
                *state.flow.borrow_mut() = Some(Flow::new(sign_in));
                match wait {
                    Next::Wait(wait) => self.workflows_account_arm(wait),
                    Next::Expired => self.workflows_account_stop(Some(EXPIRED_NOTE.into())),
                }
            }
            Err(error) => *state.note.borrow_mut() = error.message,
        }
        self.workflows_account_show();
    }

    /// Arms the timer once: it fires once and is armed again by the answer of the poll.
    fn workflows_account_arm(self: &Rc<Self>, wait: Duration) {
        let app = Rc::downgrade(self);
        self.wf
            .account
            .timer
            .start(slint::TimerMode::SingleShot, wait, move || {
                if let Some(app) = app.upgrade() {
                    app.workflows_account_tick();
                }
            });
    }

    /// The timer fired: poll, or end the sign-in when it ran out or Workflows is off screen.
    fn workflows_account_tick(self: &Rc<Self>) {
        let state = &self.wf.account;
        let (id, elapsed, expires) = match state.flow.borrow().as_ref() {
            Some(flow) => (flow.id.clone(), flow.started.elapsed(), flow.expires),
            None => return,
        };
        match on_tick(elapsed, expires, self.workflows_on_screen()) {
            Tick::LeftScreen => self.workflows_account_stop(Some(LEFT_NOTE.into())),
            Tick::Expired => self.workflows_account_stop(Some(EXPIRED_NOTE.into())),
            Tick::Poll if state.polling.get() => self.workflows_account_arm(BUSY_RETRY),
            Tick::Poll => {
                state.polling.set(true);
                let backend = self.backend.clone();
                let polled = id.clone();
                self.run(
                    async move { backend.github_signin_poll(polled).await },
                    move |app, result| app.workflows_account_answer(&id, result),
                );
            }
        }
    }

    /// A poll came back. Approval is always taken (the account is saved); anything else for a
    /// sign-in that was cancelled or replaced meanwhile is dropped.
    fn workflows_account_answer(self: &Rc<Self>, id: &str, result: CmdResult<GithubSignInPoll>) {
        let state = &self.wf.account;
        state.polling.set(false);
        let current = state.flow.borrow().as_ref().is_some_and(|f| f.id == id);
        match result {
            Ok(GithubSignInPoll::Done(account)) => self.workflows_account_signed_in(account),
            Ok(GithubSignInPoll::Pending { interval_secs }) if current => {
                let elapsed = state
                    .flow
                    .borrow()
                    .as_ref()
                    .map(|f| (f.started.elapsed(), f.expires));
                match elapsed.map(|(e, x)| after_answer(interval_secs, e, x)) {
                    Some(Next::Wait(wait)) => {
                        self.workflows_account_arm(wait);
                        self.workflows_account_show();
                    }
                    _ => self.workflows_account_stop(Some(EXPIRED_NOTE.into())),
                }
            }
            Err(error) if current => self.workflows_account_stop(Some(error.message)),
            _ => {}
        }
    }

    /// The user approved: the account is saved. Answers that need an account are asked now.
    fn workflows_account_signed_in(self: &Rc<Self>, account: GithubAccountView) {
        self.workflows_account_stop(None);
        self.workflows_account_set(Some(account));
        self.workflows_refresh(false);
        self.workflows_repo_auto(false);
    }

    /// Ends the sign-in being started or waited for: stops the timer, forgets it, tells the
    /// backend to drop it, and shows `note`.
    fn workflows_account_stop(self: &Rc<Self>, note: Option<String>) {
        let state = &self.wf.account;
        state.timer.stop();
        state.epoch.set(state.epoch.get() + 1);
        state.starting.set(false);
        state.copied.set(false);
        let flow = state.flow.borrow_mut().take();
        if let Some(flow) = flow {
            self.workflows_account_drop(flow.id);
        }
        *state.note.borrow_mut() = note.unwrap_or_default();
        self.workflows_account_show();
    }

    /// Tells the backend to forget sign-in `id`. Nothing to say about the outcome.
    fn workflows_account_drop(self: &Rc<Self>, id: String) {
        let backend = self.backend.clone();
        self.run(
            async move { backend.github_signin_cancel(id).await },
            |_, _| {},
        );
    }

    /// Copy code: the code goes to the clipboard.
    fn workflows_account_copy(self: &Rc<Self>) {
        let state = &self.wf.account;
        let Some(code) = state.flow.borrow().as_ref().map(|f| f.code.clone()) else {
            return;
        };
        let copied = arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(code))
            .is_ok();
        state.copied.set(copied);
        *state.note.borrow_mut() = if copied { "" } else { COPY_FAILED }.into();
        self.workflows_account_show();
    }

    /// Open GitHub: the page the backend named for the code, in the browser.
    fn workflows_account_open_code_page(self: &Rc<Self>) {
        let uri = self
            .wf
            .account
            .flow
            .borrow()
            .as_ref()
            .map(|f| f.uri.clone());
        if let Some(uri) = uri {
            self.workflows_account_open(&uri);
        }
    }

    /// Install on repositories: the page where the GitHub App is installed, in the browser.
    fn workflows_account_open_install_page(self: &Rc<Self>) {
        let url = self
            .wf
            .account
            .account
            .borrow()
            .as_ref()
            .and_then(|a| a.install_url.clone());
        if let Some(url) = url {
            self.workflows_account_open(&url);
        }
    }

    /// The one place the block opens the browser; the platform helper refuses anything that is
    /// not a page on github.com.
    fn workflows_account_open(&self, url: &str) {
        let state = &self.wf.account;
        *state.note.borrow_mut() = crate::platform::open_github_page(url)
            .err()
            .unwrap_or_default();
        self.workflows_account_show();
    }

    /// Sign out pressed: ask first.
    fn workflows_account_sign_out_ask(self: &Rc<Self>) {
        let login = self
            .wf
            .account
            .account
            .borrow()
            .as_ref()
            .map(|a| a.login.clone());
        let Some(login) = login else { return };
        self.ask(
            Question {
                title: format!("Sign out of GitHub as {login}?"),
                body: SIGN_OUT_BODY.into(),
                confirm: "Sign out".into(),
                danger: false,
            },
            Pending::GithubSignOut,
        );
    }

    /// The user confirmed: the backend deletes the saved sign-in from this PC.
    pub(crate) fn workflows_account_sign_out(self: &Rc<Self>) {
        let backend = self.backend.clone();
        self.run(
            async move { backend.github_sign_out().await },
            |app, result| match result {
                Ok(()) => {
                    app.wf.account.note.borrow_mut().clear();
                    app.workflows_account_set(None);
                    app.workflows_refresh(false);
                }
                Err(error) => {
                    *app.wf.account.note.borrow_mut() = error.message;
                    app.workflows_account_show();
                }
            },
        );
    }
}
