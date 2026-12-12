//! Error tracking (MON-IMPL-49, MON-IMPL-50; `docs/MONITORING.md` section 7): the projects of
//! the hub with their issues, on the Hub page for every project and on the Errors tab of an
//! app for its own. An issue opens to its events; an event shows its stack trace, with the
//! original file, line and function where the hub had the source map (`detail`). A project's
//! keys, DSN, snippet, quota and source maps are its setup (`setup`).
//!
//! The hub is asked when the page or the tab opens, when a filter, a page or a project is
//! picked, on "Read again" and after a change; never on a timer. One read of each kind runs
//! at a time and an answer to an older one is dropped. Everything an application sent is
//! untrusted text: plain, cut, and no link is opened.

mod detail;
mod project;
mod setup;
mod snippets;
mod words;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{IssueFilter, IssuePage, IssueSort, ProjectView};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{App, ErrEvent, ErrIssue, MainWindow, MonErrors};

use super::chart::local_offset_ms;
use super::hub::{project_of, Scope};
use super::tabs::Tab;
use super::wording::said;
use super::{sync_rows, Page};

use self::words::{issue_row, page_note, project_label, PAGE, SORTS, STATES};

const READING: &str = "Asking the hub...";
const NO_PROJECT: &str = "No error project yet. Create one to get a DSN for an application.";
const NO_PROJECT_OF_APP: &str =
    "This app has no error project that the hub still has. Create one, or attach one on the \
     Hub page.";

/// What the panel shows under the project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum View {
    #[default]
    Issues,
    Setup,
}

#[derive(Default)]
pub(super) struct Errors {
    /// What the panel on screen shows; `None` while neither the Hub page nor an Errors tab
    /// is in front.
    scope: RefCell<Option<Scope>>,
    /// The projects were read for the hub as it is now.
    loaded: Cell<bool>,
    reading: Cell<bool>,
    /// Bumped by every read of the projects and when the panel leaves.
    request: Cell<u64>,
    /// Every project of the hub, as it was last read.
    projects: RefCell<Vec<ProjectView>>,
    /// The project that is shown.
    project: Cell<Option<i64>>,
    /// What the last read or change said, and whether it failed.
    status: RefCell<(String, bool)>,
    view: Cell<View>,
    /// The filter of the list: places in [`STATES`] and [`SORTS`], the text and the offset.
    state: Cell<usize>,
    sort: Cell<usize>,
    text: RefCell<String>,
    offset: Cell<u32>,
    page: RefCell<Option<IssuePage>>,
    /// Bumped by every read of the list: an answer to an older one is dropped.
    issues_request: Cell<u64>,
    /// The project and the issue a jump asked for, until the projects are read.
    wanted: RefCell<Option<(i64, Option<i64>)>>,
    detail: detail::Detail,
    setup: setup::Setup,
    form: project::ProjectForm,
    issue_model: Rc<VecModel<ErrIssue>>,
    event_model: Rc<VecModel<ErrEvent>>,
}

impl App {
    /// Connect the errors panel to its handlers.
    pub(super) fn monitoring_errors_init(self: &Rc<Self>, ui: &MainWindow) {
        let view = ui.global::<MonErrors>();
        let errors = &self.mon.errors;
        view.set_issues(ModelRc::from(errors.issue_model.clone()));
        view.set_events(ModelRc::from(errors.event_model.clone()));
        let words = |list: Vec<&str>| -> ModelRc<SharedString> {
            let list: Vec<SharedString> = list.into_iter().map(SharedString::from).collect();
            ModelRc::new(VecModel::from(list))
        };
        view.set_state_names(words(STATES.iter().map(|(word, _)| *word).collect()));
        view.set_sorts(words(SORTS.to_vec()));
        view.set_frameworks(words(snippets::FRAMEWORKS.to_vec()));
        macro_rules! wire {
            ($on:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = self.clone();
                view.$on(move |$($arg),*| $body);
            }};
        }
        wire!(on_read, |app| app.monitoring_errors_again());
        wire!(on_project_picked, |app, index| app
            .monitoring_errors_project_picked(index));
        wire!(on_view_picked, |app, id| app
            .monitoring_errors_view_picked(&id));
        wire!(on_state_picked, |app, index| app.monitoring_errors_filter(
            Some(index),
            None,
            None
        ));
        wire!(on_sort_picked, |app, index| app.monitoring_errors_filter(
            None,
            Some(index),
            None
        ));
        wire!(on_search, |app, text| app.monitoring_errors_filter(
            None,
            None,
            Some(&text)
        ));
        wire!(on_page, |app, delta| app.monitoring_errors_page(delta));
        wire!(on_issue_toggle, |app, id| app
            .monitoring_errors_issue_toggle(&id));
        wire!(on_issue_act, |app, action| app
            .monitoring_errors_issue_act(&action));
        wire!(on_event_picked, |app, id| app
            .monitoring_errors_event_picked(&id));
        wire!(on_key_add, |app| app.monitoring_errors_key_add());
        wire!(on_key_revoke, |app, key| app
            .monitoring_errors_key_revoke(&key));
        wire!(on_dsn_copy, |app, index| app
            .monitoring_errors_dsn_copy(index));
        wire!(on_framework_picked, |app, index| app
            .monitoring_errors_framework_picked(index));
        wire!(on_snippet_copy, |app| app.monitoring_errors_snippet_copy());
        wire!(on_maps_delete, |app, index| app
            .monitoring_errors_maps_delete(index));
        wire!(on_token_new, |app| app.monitoring_errors_token_new());
        wire!(on_project_create, |app| app
            .monitoring_errors_project_dialog(false));
        wire!(on_project_attach, |app| app
            .monitoring_errors_project_dialog(true));
        wire!(on_project_delete, |app| app.monitoring_errors_delete());
        wire!(on_proj_save, |app| app.monitoring_errors_project_save());
    }

    /// What the errors panel on screen shows, if one is in front.
    fn monitoring_errors_scope(&self) -> Option<Scope> {
        if !self.mon.shown.get() {
            return None;
        }
        match &*self.mon.page.borrow() {
            Page::Hub => Some(Scope::Hub),
            Page::App(id) if self.mon.tab.get() == Tab::Errors => Some(Scope::App(id.clone())),
            _ => None,
        }
    }

    /// The Errors tab opens on the project of this `error_project` component and, when it
    /// names one, on that issue ("Jump to cause").
    pub(super) fn monitoring_errors_show(&self, component_id: &str, issue: Option<&str>) {
        let project = self
            .mon
            .components
            .borrow()
            .iter()
            .find(|component| component.id == component_id)
            .and_then(project_of);
        if let Some(project) = project {
            let issue = issue.and_then(|issue| issue.trim().parse().ok());
            *self.mon.errors.wanted.borrow_mut() = Some((project, issue));
        }
    }

    /// Show the projects of what is in front now, and read them when they were not. Called
    /// whenever the page, the tab, the components or the hub's state change.
    pub(super) fn monitoring_errors_sync(self: &Rc<Self>) {
        let errors = &self.mon.errors;
        let Some(scope) = self.monitoring_errors_scope() else {
            self.monitoring_errors_leave();
            return;
        };
        if errors.scope.borrow().as_ref() != Some(&scope) {
            // Another app's tab or the Hub page: the project on screen belongs to the old one.
            self.monitoring_errors_forget_project();
            *errors.scope.borrow_mut() = Some(scope);
        }
        match self.monitoring_hub_gap(true) {
            Some(gap) => {
                errors.loaded.set(false);
                errors.projects.borrow_mut().clear();
                self.monitoring_errors_forget_project();
                if gap.is_empty() {
                    self.monitoring_hub_ensure();
                    *errors.status.borrow_mut() = (READING.to_string(), false);
                } else {
                    *errors.status.borrow_mut() = (gap, false);
                }
            }
            None if !errors.loaded.get() && !errors.reading.get() => self.monitoring_errors_read(),
            None => self.monitoring_errors_pick(),
        }
        self.monitoring_errors_publish();
    }

    /// The panel left the screen: nothing of its reads is kept, and answers still on their
    /// way are dropped.
    pub(super) fn monitoring_errors_leave(&self) {
        let errors = &self.mon.errors;
        if errors.scope.borrow_mut().take().is_none() {
            return;
        }
        errors.request.set(errors.request.get() + 1);
        errors.reading.set(false);
        errors.loaded.set(false);
        errors.projects.borrow_mut().clear();
        *errors.status.borrow_mut() = Default::default();
        self.monitoring_errors_forget_project();
    }

    /// No project is shown any more: its issues, its open issue and its setup go.
    fn monitoring_errors_forget_project(&self) {
        let errors = &self.mon.errors;
        errors.project.set(None);
        errors.issues_request.set(errors.issues_request.get() + 1);
        errors.page.borrow_mut().take();
        errors.offset.set(0);
        errors.issue_model.set_vec(Vec::new());
        self.monitoring_errors_issue_close();
        self.monitoring_errors_setup_forget();
    }

    /// "Read again": the projects, then what is shown of the picked one.
    pub(super) fn monitoring_errors_again(self: &Rc<Self>) {
        if self.mon.errors.scope.borrow().is_none() {
            return;
        }
        if self.monitoring_hub_gap(true).is_some() {
            self.monitoring_hub_load(true);
            return;
        }
        self.monitoring_errors_read();
    }

    fn monitoring_errors_read(self: &Rc<Self>) {
        let errors = &self.mon.errors;
        if errors.scope.borrow().is_none() || errors.reading.get() {
            return;
        }
        let request = errors.request.get() + 1;
        errors.request.set(request);
        errors.reading.set(true);
        if !errors.loaded.get() {
            *errors.status.borrow_mut() = (READING.to_string(), false);
        }
        self.monitoring_errors_publish();
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_projects().await },
            move |app, result| app.monitoring_errors_loaded(request, result),
        );
    }

    fn monitoring_errors_loaded(
        self: &Rc<Self>,
        request: u64,
        result: Result<Vec<ProjectView>, CoreError>,
    ) {
        let errors = &self.mon.errors;
        if request != errors.request.get() {
            return;
        }
        errors.reading.set(false);
        // A failed first read is not asked again by every redraw: "Read again" does.
        errors.loaded.set(true);
        match result {
            Ok(projects) => {
                *errors.projects.borrow_mut() = projects;
                *errors.status.borrow_mut() = Default::default();
            }
            Err(error) => *errors.status.borrow_mut() = (said(&error), true),
        }
        // What is shown of the picked project is read again with its projects.
        let picked = errors.project.take();
        self.monitoring_errors_pick_from(picked);
        self.monitoring_errors_publish();
    }

    /// The projects of the panel: all of them on the Hub page, an app's own on its tab.
    fn monitoring_errors_shown(&self) -> Vec<ProjectView> {
        let errors = &self.mon.errors;
        let scope = errors.scope.borrow().clone();
        errors
            .projects
            .borrow()
            .iter()
            .filter(|project| match &scope {
                Some(Scope::App(id)) => project.app_id.as_deref() == Some(id.as_str()),
                _ => true,
            })
            .cloned()
            .collect()
    }

    /// The project that is shown, as it was last read.
    fn monitoring_errors_project(&self) -> Option<ProjectView> {
        let id = self.mon.errors.project.get()?;
        self.mon
            .errors
            .projects
            .borrow()
            .iter()
            .find(|project| project.id == id)
            .cloned()
    }

    /// Keep the picked project while the panel still has it; otherwise show the first.
    fn monitoring_errors_pick(self: &Rc<Self>) {
        let errors = &self.mon.errors;
        let shown = self.monitoring_errors_shown();
        let picked = errors.project.get();
        let jump = errors.wanted.borrow().is_some();
        if jump || picked.is_none_or(|id| !shown.iter().any(|project| project.id == id)) {
            self.monitoring_errors_pick_from(picked);
        }
    }

    /// Show the project a jump asked for, else `before` while the panel has it, else the
    /// first, and read what the view shows of it.
    fn monitoring_errors_pick_from(self: &Rc<Self>, before: Option<i64>) {
        let errors = &self.mon.errors;
        let shown = self.monitoring_errors_shown();
        let wanted = errors.wanted.borrow_mut().take();
        let has = |id: i64| shown.iter().any(|project| project.id == id);
        let project = wanted
            .map(|(project, _)| project)
            .filter(|id| has(*id))
            .or(before.filter(|id| has(*id)))
            .or(shown.first().map(|project| project.id));
        let issue = wanted.and_then(|(wanted, issue)| issue.filter(|_| Some(wanted) == project));
        if project != before {
            self.monitoring_errors_forget_project();
        }
        errors.project.set(project);
        if project.is_none() {
            return;
        }
        if wanted.is_some() {
            errors.view.set(View::Issues);
        }
        match errors.view.get() {
            View::Issues => self.monitoring_errors_issues_read(),
            View::Setup => self.monitoring_errors_setup_read(),
        }
        if let Some(issue) = issue {
            self.monitoring_errors_issue_open(issue);
        }
    }

    /// Another project was picked in the choice.
    fn monitoring_errors_project_picked(self: &Rc<Self>, index: i32) {
        let shown = self.monitoring_errors_shown();
        let Some(project) = usize::try_from(index)
            .ok()
            .and_then(|index| shown.get(index))
        else {
            return;
        };
        if self.mon.errors.project.get() == Some(project.id) {
            return;
        }
        self.monitoring_errors_forget_project();
        self.monitoring_errors_pick_from(Some(project.id));
        self.monitoring_errors_publish();
    }

    /// "Issues" or "Setup" under the project.
    fn monitoring_errors_view_picked(self: &Rc<Self>, id: &str) {
        let errors = &self.mon.errors;
        let view = if id == "setup" {
            View::Setup
        } else {
            View::Issues
        };
        if errors.view.replace(view) == view || errors.project.get().is_none() {
            self.monitoring_errors_publish();
            return;
        }
        match view {
            View::Issues if errors.page.borrow().is_none() => self.monitoring_errors_issues_read(),
            View::Setup => self.monitoring_errors_setup_read(),
            View::Issues => {}
        }
        self.monitoring_errors_publish();
    }

    /// The state, the order or the text of the list changed: read from its first issue.
    fn monitoring_errors_filter(
        self: &Rc<Self>,
        state: Option<i32>,
        sort: Option<i32>,
        text: Option<&str>,
    ) {
        let errors = &self.mon.errors;
        let place = |index: i32, len: usize| usize::try_from(index).ok().filter(|i| *i < len);
        let mut changed = false;
        if let Some(state) = state.and_then(|index| place(index, STATES.len())) {
            changed |= errors.state.replace(state) != state;
        }
        if let Some(sort) = sort.and_then(|index| place(index, SORTS.len())) {
            changed |= errors.sort.replace(sort) != sort;
        }
        if let Some(text) = text {
            let text = text.trim().to_string();
            changed |= *errors.text.borrow() != text;
            *errors.text.borrow_mut() = text;
        }
        if changed {
            errors.offset.set(0);
            self.monitoring_errors_issues_read();
        }
    }

    /// "Previous" or "Next" under the list.
    fn monitoring_errors_page(self: &Rc<Self>, delta: i32) {
        let errors = &self.mon.errors;
        let offset = errors.offset.get();
        let more = errors.page.borrow().as_ref().is_some_and(|page| page.more);
        let next = match delta.signum() {
            1 if more => offset + PAGE,
            -1 if offset > 0 => offset.saturating_sub(PAGE),
            _ => return,
        };
        errors.offset.set(next);
        self.monitoring_errors_issues_read();
    }

    /// Read one page of the picked project's issues.
    pub(super) fn monitoring_errors_issues_read(self: &Rc<Self>) {
        let errors = &self.mon.errors;
        let Some(project_id) = errors.project.get() else {
            return;
        };
        let request = errors.issues_request.get() + 1;
        errors.issues_request.set(request);
        let text = errors.text.borrow().clone();
        let filter = IssueFilter {
            project_id,
            state: STATES[errors.state.get()].1,
            sort: if errors.sort.get() == 1 {
                IssueSort::Count
            } else {
                IssueSort::LastSeen
            },
            text: Some(text).filter(|text| !text.is_empty()),
            offset: errors.offset.get(),
            limit: PAGE,
        };
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<MonErrors>().set_page_note(READING.into());
        }
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_hub_issues(filter).await },
            move |app, result| {
                let errors = &app.mon.errors;
                if request != errors.issues_request.get() {
                    return;
                }
                match result {
                    Ok(page) => {
                        *errors.page.borrow_mut() = Some(page);
                        if errors.status.borrow().1 {
                            *errors.status.borrow_mut() = Default::default();
                        }
                    }
                    Err(error) => {
                        errors.page.borrow_mut().take();
                        *errors.status.borrow_mut() = (said(&error), true);
                    }
                }
                app.monitoring_errors_publish();
            },
        );
    }

    /// Draw the panel from what is known now.
    pub(super) fn monitoring_errors_publish(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonErrors>();
        let errors = &self.mon.errors;
        let on_app = matches!(&*errors.scope.borrow(), Some(Scope::App(_)));
        let shown = self.monitoring_errors_shown();
        let apps = self.mon.apps.borrow();
        let labels: Vec<SharedString> = shown
            .iter()
            .map(|project| {
                let app = project.app_id.as_ref().and_then(|id| {
                    apps.iter()
                        .find(|app| app.app.id == *id)
                        .map(|app| app.app.name.as_str())
                });
                project_label(project, app).into()
            })
            .collect();
        let index = errors
            .project
            .get()
            .and_then(|id| shown.iter().position(|project| project.id == id));
        let (mut status, failed) = errors.status.borrow().clone();
        if status.is_empty() && errors.loaded.get() && shown.is_empty() {
            status = if on_app {
                NO_PROJECT_OF_APP
            } else {
                NO_PROJECT
            }
            .to_string();
        }
        view.set_for_app(on_app);
        view.set_status(status.into());
        view.set_failed(failed);
        view.set_reading(errors.reading.get());
        view.set_projects(ModelRc::new(VecModel::from(labels)));
        view.set_project(index.map_or(-1, |index| index as i32));
        view.set_view(
            match errors.view.get() {
                View::Issues => "issues",
                View::Setup => "setup",
            }
            .into(),
        );
        view.set_state_filter(errors.state.get() as i32);
        view.set_sort(errors.sort.get() as i32);
        let page = errors.page.borrow();
        let rows: Vec<ErrIssue> = page
            .iter()
            .flat_map(|page| page.issues.iter())
            .map(|row| issue_row(row, &local_offset_ms))
            .collect();
        sync_rows(&errors.issue_model, rows);
        let filtered = !errors.text.borrow().is_empty() || STATES[errors.state.get()].1.is_some();
        if let Some(page) = page.as_ref() {
            view.set_page_note(page_note(page, filtered).into());
        } else if index.is_none() {
            view.set_page_note("".into());
        }
        view.set_has_previous(errors.offset.get() > 0);
        view.set_has_next(page.as_ref().is_some_and(|page| page.more));
        drop(page);
        drop(apps);
        self.monitoring_errors_setup_publish();
    }

    /// A dialog closed: a save still on its way no longer answers to it.
    pub(in crate::monitoring) fn monitoring_errors_dialog_closed(&self) {
        self.monitoring_errors_project_closed();
    }
}
