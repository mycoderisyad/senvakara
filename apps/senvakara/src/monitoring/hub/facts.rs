//! What the hub knows that All apps and the Overview show: the state of every web endpoint
//! from its linked checks, and how many issues of every error project are unresolved.
//!
//! Both are read when the hub's state arrives and when a page that shows them opens, at most
//! once in [`FRESH_MS`]; never on a timer. A value that was not read says why and is never a
//! number.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use senvakara_app::monitoring::{
    ComponentRecord, EndpointState, IssueFilter, IssueSort, IssueState, Status, MAX_ISSUE_PAGE,
};

use crate::App;

use super::super::chart::{local_offset_ms, moment_text, OffsetFn};
use super::super::table::Cell;
use super::super::tabs::{ENDPOINT_KIND, ERROR_PROJECT_KIND};
use super::super::wording::{count, sentence};
use super::super::{now_ms, Page};

/// How long a read stays good enough not to be asked again when a page opens.
const FRESH_MS: i64 = 30_000;

/// The unresolved issues of one project, as far as one page of the hub counts them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Unresolved {
    count: u32,
    /// The hub has more than the page that was counted.
    more: bool,
}

/// A component as the Overview shows it from what the hub said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::monitoring) struct HubFacts {
    pub(in crate::monitoring) tone: &'static str,
    pub(in crate::monitoring) word: String,
    pub(in crate::monitoring) note: String,
}

#[derive(Default)]
pub(in crate::monitoring) struct Facts {
    /// The state of each web endpoint, by component id.
    endpoints: RefCell<HashMap<String, EndpointState>>,
    /// The unresolved issues of each project that was asked, by project id.
    issues: RefCell<HashMap<i64, Unresolved>>,
    read_ms: StdCell<i64>,
    reading: StdCell<bool>,
    /// Bumped by every read and when the hub changes: an older answer is dropped.
    request: StdCell<u64>,
}

impl Facts {
    /// Another host is the hub, or none: what was read is about the old one.
    pub(super) fn clear(&self) {
        self.request.set(self.request.get() + 1);
        self.reading.set(false);
        self.read_ms.set(0);
        self.endpoints.borrow_mut().clear();
        self.issues.borrow_mut().clear();
    }
}

/// The project a component of kind `error_project` stands for: its locator is the hub's id.
pub(in crate::monitoring) fn project_of(component: &ComponentRecord) -> Option<i64> {
    (component.kind == ERROR_PROJECT_KIND)
        .then(|| component.locator.trim().parse().ok())
        .flatten()
}

/// The Uptime cell of an app with `endpoints` web endpoints, `states` of which the hub
/// described.
pub(super) fn uptime_cell(endpoints: usize, states: &[&EndpointState]) -> Cell {
    if endpoints == 0 {
        return Cell::missing("no web endpoint");
    }
    if states.is_empty() {
        return Cell::missing("not read yet");
    }
    if states.iter().all(|state| state.unavailable.is_some()) {
        return Cell::missing("the hub did not answer");
    }
    let of = |status: Status| states.iter().filter(|state| state.status == status).count();
    let (down, up) = (of(Status::Down), of(Status::Up));
    if down > 0 {
        let text = if endpoints == 1 {
            "Down".to_string()
        } else {
            format!("{down} of {endpoints} down")
        };
        return Cell::of(0.0, text);
    }
    if up == endpoints {
        return Cell::of(2.0, "Up".to_string());
    }
    if up > 0 {
        return Cell::of(1.0, format!("{up} of {endpoints} up"));
    }
    Cell::missing("no check result yet")
}

/// The Errors cell of an app whose error projects are `projects`.
pub(super) fn errors_cell(projects: &[i64], issues: &HashMap<i64, Unresolved>) -> Cell {
    if projects.is_empty() {
        return Cell::missing("no error project");
    }
    let known: Vec<&Unresolved> = projects.iter().filter_map(|id| issues.get(id)).collect();
    if known.is_empty() {
        return Cell::missing("not read yet");
    }
    let total: u32 = known.iter().map(|unresolved| unresolved.count).sum();
    let more = known.iter().any(|unresolved| unresolved.more);
    let text = if more {
        format!("{total}+")
    } else {
        total.to_string()
    };
    Cell::of(f64::from(total), text)
}

/// A web endpoint on the Overview.
pub(super) fn endpoint_facts(state: &EndpointState, offset: OffsetFn) -> HubFacts {
    if let Some(reason) = &state.unavailable {
        return HubFacts {
            tone: "idle",
            word: "Not available".to_string(),
            note: sentence(reason),
        };
    }
    if state.check_ids.is_empty() {
        return HubFacts {
            tone: "idle",
            word: "No check".to_string(),
            note: "No uptime check is linked to this endpoint. Add one on the Uptime tab."
                .to_string(),
        };
    }
    let mut notes = Vec::new();
    if let Some(incident) = &state.open_incident {
        notes.push(sentence(&format!(
            "Down since {}: {}",
            moment_text(incident.started_ms, offset),
            incident.cause
        )));
    }
    if let Some(days) = state.days_left {
        notes.push(super::super::uptime::days_text(days));
    }
    let (tone, word) = match state.status {
        Status::Down => ("attention", "Down"),
        Status::Up => ("live", "Up"),
        Status::Unknown => ("idle", "No result yet"),
    };
    HubFacts {
        tone,
        word: word.to_string(),
        note: notes.join(" "),
    }
}

/// An error project on the Overview.
pub(super) fn project_facts(unresolved: &Unresolved) -> HubFacts {
    let plus = if unresolved.more { "+" } else { "" };
    match unresolved.count {
        0 => HubFacts {
            tone: "live",
            word: "No open issue".to_string(),
            note: String::new(),
        },
        n => HubFacts {
            tone: "attention",
            word: format!("{n}{plus} unresolved"),
            note: format!(
                "{}{} not resolved yet. The Errors tab lists them.",
                if unresolved.more { "More than " } else { "" },
                count(n as usize, "issue is", "issues are")
            ),
        },
    }
}

/// What one read brings.
type Read = (Vec<EndpointState>, HashMap<i64, Unresolved>);

impl App {
    /// The Uptime and the Errors cell of an app in All apps.
    pub(in crate::monitoring) fn monitoring_hub_cells(&self, app_id: &str) -> (Cell, Cell) {
        let facts = &self.mon.hub.facts;
        let components = self.mon.components.borrow();
        let own = || {
            components
                .iter()
                .filter(|component| component.app_id == app_id)
        };
        let endpoints: Vec<&ComponentRecord> = own()
            .filter(|component| component.kind == ENDPOINT_KIND)
            .collect();
        let projects: Vec<i64> = own().filter_map(project_of).collect();
        let no_hub = |errors: bool| match self.monitoring_hub_gap(errors) {
            Some(gap) if gap.is_empty() => Some("waiting for the hub"),
            Some(_) => Some("needs the hub"),
            None => None,
        };
        let uptime = match no_hub(false) {
            Some(reason) if !endpoints.is_empty() => Cell::missing(reason),
            _ => {
                let states = facts.endpoints.borrow();
                let known: Vec<&EndpointState> = endpoints
                    .iter()
                    .filter_map(|component| states.get(&component.id))
                    .collect();
                uptime_cell(endpoints.len(), &known)
            }
        };
        let errors = match no_hub(true) {
            Some(reason) if !projects.is_empty() => Cell::missing(reason),
            _ => errors_cell(&projects, &facts.issues.borrow()),
        };
        (uptime, errors)
    }

    /// What the hub said of a web endpoint or an error project, for its row of the Overview;
    /// `None` for another kind and while nothing was read.
    pub(in crate::monitoring) fn monitoring_hub_facts(
        &self,
        component_id: &str,
    ) -> Option<HubFacts> {
        let facts = &self.mon.hub.facts;
        if let Some(state) = facts.endpoints.borrow().get(component_id) {
            return Some(endpoint_facts(state, &local_offset_ms));
        }
        let components = self.mon.components.borrow();
        let project = components
            .iter()
            .find(|component| component.id == component_id)
            .and_then(project_of)?;
        facts.issues.borrow().get(&project).map(project_facts)
    }

    /// Read the endpoint states and the unresolved issues again when a page that shows them
    /// is in front and the last read is older than [`FRESH_MS`] (`force`: whatever its age).
    pub(in crate::monitoring) fn monitoring_hub_facts_read(self: &Rc<Self>, force: bool) {
        let facts = &self.mon.hub.facts;
        let wanted = self.mon.shown.get()
            && match &*self.mon.page.borrow() {
                Page::AllApps => true,
                Page::App(_) => self.mon.tab.get() == super::super::tabs::Tab::Overview,
                _ => false,
            };
        if !wanted || facts.reading.get() {
            return;
        }
        if !force && now_ms() - facts.read_ms.get() < FRESH_MS {
            return;
        }
        let (has_endpoint, projects) = {
            let components = self.mon.components.borrow();
            let mut projects: Vec<i64> = components.iter().filter_map(project_of).collect();
            projects.sort_unstable();
            projects.dedup();
            (
                components
                    .iter()
                    .any(|component| component.kind == ENDPOINT_KIND),
                projects,
            )
        };
        if !has_endpoint && projects.is_empty() {
            return;
        }
        if self.monitoring_hub_status().is_none() {
            // The answer starts this read again.
            self.monitoring_hub_ensure();
            return;
        }
        let ask_uptime = has_endpoint && self.monitoring_hub_gap(false).is_none();
        let ask_errors = !projects.is_empty() && self.monitoring_hub_gap(true).is_none();
        if !ask_uptime && !ask_errors {
            return;
        }
        let request = facts.request.get() + 1;
        facts.request.set(request);
        facts.reading.set(true);
        let backend = self.backend.clone();
        self.run(
            async move {
                // One call at a time; a part the hub does not answer stays unread.
                let endpoints = if ask_uptime {
                    backend
                        .monitoring_hub_endpoint_states()
                        .await
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let mut issues = HashMap::new();
                for project_id in projects.into_iter().filter(|_| ask_errors) {
                    let filter = IssueFilter {
                        project_id,
                        state: Some(IssueState::Unresolved),
                        sort: IssueSort::LastSeen,
                        text: None,
                        offset: 0,
                        limit: MAX_ISSUE_PAGE,
                    };
                    if let Ok(page) = backend.monitoring_hub_issues(filter).await {
                        issues.insert(
                            project_id,
                            Unresolved {
                                count: page.issues.len() as u32,
                                more: page.more,
                            },
                        );
                    }
                }
                (endpoints, issues)
            },
            move |app, read: Read| {
                let facts = &app.mon.hub.facts;
                if request != facts.request.get() {
                    return;
                }
                facts.reading.set(false);
                facts.read_ms.set(now_ms());
                let (endpoints, issues) = read;
                *facts.endpoints.borrow_mut() = endpoints
                    .into_iter()
                    .map(|state| (state.component_id.clone(), state))
                    .collect();
                *facts.issues.borrow_mut() = issues;
                if app.mon.shown.get() {
                    app.monitoring_publish();
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(_: i64) -> i64 {
        0
    }

    fn endpoint(status: Status) -> EndpointState {
        EndpointState {
            component_id: "c1".into(),
            app_id: "a1".into(),
            status,
            check_ids: vec!["k1".into()],
            open_incident: None,
            days_left: None,
            unavailable: None,
        }
    }

    #[test]
    fn an_app_without_an_endpoint_or_a_read_has_no_uptime_and_says_why() {
        assert_eq!(uptime_cell(0, &[]).reason, "no web endpoint");
        assert_eq!(uptime_cell(1, &[]).reason, "not read yet");
        let unknown = endpoint(Status::Unknown);
        let cell = uptime_cell(1, &[&unknown]);
        assert_eq!(
            (cell.value, cell.reason.as_str()),
            (None, "no check result yet")
        );
        let silent = EndpointState {
            unavailable: Some("The hub did not answer".into()),
            ..endpoint(Status::Unknown)
        };
        assert_eq!(uptime_cell(1, &[&silent]).reason, "the hub did not answer");
    }

    #[test]
    fn one_endpoint_down_makes_the_app_down_and_sorts_first() {
        let (up, down) = (endpoint(Status::Up), endpoint(Status::Down));
        assert_eq!(uptime_cell(1, &[&down]).text, "Down");
        let mixed = uptime_cell(2, &[&up, &down]);
        assert_eq!(
            (mixed.value, mixed.text.as_str()),
            (Some(0.0), "1 of 2 down")
        );
        let fine = uptime_cell(2, &[&up, &up]);
        assert_eq!((fine.value, fine.text.as_str()), (Some(2.0), "Up"));
        let unknown = endpoint(Status::Unknown);
        assert_eq!(uptime_cell(2, &[&up, &unknown]).text, "1 of 2 up");
    }

    #[test]
    fn unresolved_issues_add_up_over_the_projects_of_an_app() {
        let mut issues = HashMap::new();
        assert_eq!(errors_cell(&[], &issues).reason, "no error project");
        assert_eq!(errors_cell(&[1], &issues).reason, "not read yet");
        issues.insert(
            1,
            Unresolved {
                count: 3,
                more: false,
            },
        );
        issues.insert(
            2,
            Unresolved {
                count: 200,
                more: true,
            },
        );
        let one = errors_cell(&[1], &issues);
        assert_eq!((one.value, one.text.as_str()), (Some(3.0), "3"));
        assert_eq!(errors_cell(&[1, 2], &issues).text, "203+");
        issues.insert(3, Unresolved::default());
        // No unresolved issue is a read value, not a missing one.
        assert_eq!(errors_cell(&[3], &issues).value, Some(0.0));
    }

    #[test]
    fn an_endpoint_on_the_overview_says_its_state_and_its_open_incident() {
        let facts = endpoint_facts(&endpoint(Status::Up), &utc);
        assert_eq!((facts.tone, facts.word.as_str()), ("live", "Up"));
        let unlinked = EndpointState {
            check_ids: Vec::new(),
            ..endpoint(Status::Unknown)
        };
        assert_eq!(endpoint_facts(&unlinked, &utc).word, "No check");
        let down = EndpointState {
            open_incident: Some(senvakara_app::monitoring::IncidentRow {
                id: 1,
                check_id: "k1".into(),
                started_ms: 1_800_000_000_000,
                ended_ms: None,
                cause: "connection\trefused".into(),
                failed_checks: 3,
            }),
            ..endpoint(Status::Down)
        };
        let facts = endpoint_facts(&down, &utc);
        assert_eq!(facts.tone, "attention");
        assert_eq!(
            facts.note,
            "Down since Jan 15 08:00:00: connection refused."
        );
    }

    #[test]
    fn a_project_on_the_overview_counts_its_unresolved_issues() {
        assert_eq!(project_facts(&Unresolved::default()).word, "No open issue");
        let many = project_facts(&Unresolved {
            count: 200,
            more: true,
        });
        assert_eq!(many.word, "200+ unresolved");
        assert!(many
            .note
            .starts_with("More than 200 issues are not resolved"));
    }

    #[test]
    fn only_an_error_project_with_a_number_as_its_locator_is_a_project() {
        let component = |kind: &str, locator: &str| ComponentRecord {
            id: "c1".into(),
            app_id: "a1".into(),
            name: "checkout".into(),
            kind: kind.into(),
            host_id: None,
            locator: locator.into(),
            sources: Vec::new(),
            confirmed: true,
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert_eq!(project_of(&component("error_project", "42")), Some(42));
        assert_eq!(project_of(&component("error_project", "x")), None);
        assert_eq!(project_of(&component("web_endpoint", "42")), None);
    }
}
