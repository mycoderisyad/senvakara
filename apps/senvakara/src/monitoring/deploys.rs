//! The Deploys tab of one app (MON-IMPL-27): the deployments and workflow runs of its hosted
//! components and repositories in one list, then the health, domains, requests and security
//! alerts of one component, and the build log of a deployment.
//!
//! The providers are asked when the tab opens, when another component is picked and on "Read
//! again"; never on a timer. One read of each kind runs at a time, the parts of a component
//! one after the other, and an answer to an older read is dropped. Data a provider does not
//! give (no connection, a plan or rate limit, this app's own request budget) is shown as its
//! sentence. Everything a provider sent is untrusted text: plain, cut, and no link is opened.

mod rows;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use senvakara_app::monitoring::{
    DeploysView, DomainView, Fetched, HealthView, LogEntry, LogQuery, SecurityAlertsView,
    TrafficView,
};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{App, ChartView, MonDeploy, MonLogLine, MonSecSection, Monitoring};

use super::chart::{local_offset_ms, ChartGroup, ChartSpec, Style, Unit};
use super::tabs::{is_provider, Tab};
use super::wording::{plain, said, unavailable, NAME_CAP};
use super::{now_ms, Page};

use self::rows::{
    alert_sections, deploy_row, domain_section, gap_section, has_build_log, health_section,
    log_lines, log_status, offers, status_text, traffic_note, traffic_series, Offers,
};

const READING: &str = "Asking the providers...";
/// The window of the requests chart, in seconds.
const TRAFFIC_SPAN_SECS: i32 = 86_400;

/// The requests chart of the picked component.
struct Built {
    group: Rc<ChartGroup>,
    requests: i32,
}

/// What a row with a build log hands back: the component, the deployment and its title.
struct LogTarget {
    component_id: String,
    deployment_id: String,
    title: String,
}

/// The parts of one component, each asked only where its provider offers it.
#[derive(Default)]
struct Details {
    health: Option<Fetched<HealthView>>,
    domains: Option<Fetched<Vec<DomainView>>>,
    traffic: Option<Fetched<TrafficView>>,
    alerts: Option<Fetched<SecurityAlertsView>>,
}

#[derive(Default)]
pub(super) struct Deploys {
    /// The app whose Deploys tab is on screen.
    entered: RefCell<Option<String>>,
    /// Bumped by every read of the list and when the tab is left.
    request: Cell<u64>,
    reading: Cell<bool>,
    /// The rows that have a build log, in the order their `log` index counts.
    logs: RefCell<Vec<LogTarget>>,
    /// The provider components of the app: id, name and locator.
    components: RefCell<Vec<(String, String, String)>>,
    /// The id of the component whose details are shown.
    picked: RefCell<Option<String>>,
    /// Bumped by every read of a component's details and when the tab is left.
    detail_request: Cell<u64>,
    detail_reading: Cell<bool>,
    built: RefCell<Option<Built>>,
    /// Bumped by every build log that is opened or closed.
    log_request: Cell<u64>,
}

/// Ask the parts of one component, one after the other.
async fn read_details(
    backend: Arc<senvakara_app::App>,
    component_id: String,
    offers: Offers,
    window: (i64, i64),
) -> Result<Details, CoreError> {
    let mut details = Details::default();
    if offers.health {
        details.health = Some(
            backend
                .monitoring_provider_health(component_id.clone())
                .await?,
        );
    }
    if offers.domains {
        details.domains = Some(
            backend
                .monitoring_provider_domains(component_id.clone())
                .await?,
        );
    }
    if offers.traffic {
        let query = LogQuery {
            from_ms: window.0,
            to_ms: window.1,
            source: None,
        };
        details.traffic = Some(
            backend
                .monitoring_provider_traffic(component_id.clone(), query)
                .await?,
        );
    }
    if offers.alerts {
        details.alerts = Some(backend.monitoring_security_alerts(component_id).await?);
    }
    Ok(details)
}

fn traffic_spec() -> ChartSpec {
    ChartSpec {
        title: "Requests".into(),
        unit: Unit::Count,
        empty: "No request was counted in this time range.".into(),
        ..ChartSpec::default()
    }
}

impl App {
    /// The app whose Deploys tab is the page in front.
    fn monitoring_deploys_app(&self) -> Option<String> {
        if !self.mon.shown.get() || self.mon.tab.get() != Tab::Deploys {
            return None;
        }
        match &*self.mon.page.borrow() {
            Page::App(id) => Some(id.clone()),
            _ => None,
        }
    }

    /// The charts of the tab, while it is on screen.
    pub(super) fn monitoring_deploys_group(&self) -> Option<Rc<ChartGroup>> {
        self.mon
            .deploys
            .built
            .borrow()
            .as_ref()
            .map(|built| built.group.clone())
    }

    /// Open or leave the tab to match what is on screen. Called whenever the page, the tab or
    /// the components change; cheap when nothing did.
    pub(super) fn monitoring_deploys_sync(self: &Rc<Self>) {
        let Some(app_id) = self.monitoring_deploys_app() else {
            self.monitoring_deploys_leave();
            return;
        };
        let deploys = &self.mon.deploys;
        let components: Vec<(String, String, String)> = self
            .mon
            .components
            .borrow()
            .iter()
            .filter(|component| component.app_id == app_id && is_provider(component))
            .map(|component| {
                (
                    component.id.clone(),
                    plain(&component.name, NAME_CAP),
                    component.locator.clone(),
                )
            })
            .collect();
        let same_app = deploys.entered.borrow().as_deref() == Some(app_id.as_str());
        if same_app && *deploys.components.borrow() == components {
            return;
        }
        if !same_app {
            self.monitoring_deploys_leave();
            *deploys.entered.borrow_mut() = Some(app_id);
        }
        *deploys.components.borrow_mut() = components;
        self.monitoring_deploys_read();
        self.monitoring_deploys_pick(None);
    }

    /// The tab left the screen: nothing of its reads is kept, and answers still on their way
    /// are dropped.
    pub(super) fn monitoring_deploys_leave(&self) {
        let deploys = &self.mon.deploys;
        if deploys.entered.borrow_mut().take().is_none() {
            return;
        }
        deploys.request.set(deploys.request.get() + 1);
        deploys.detail_request.set(deploys.detail_request.get() + 1);
        deploys.log_request.set(deploys.log_request.get() + 1);
        deploys.reading.set(false);
        deploys.detail_reading.set(false);
        deploys.logs.borrow_mut().clear();
        deploys.components.borrow_mut().clear();
        deploys.picked.borrow_mut().take();
        deploys.built.borrow_mut().take();
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_deploys(ModelRc::new(VecModel::<MonDeploy>::default()));
            view.set_deploy_gaps(MonSecSection::default());
            view.set_deploy_status("".into());
            view.set_deploy_failed(false);
            view.set_deploy_reading(false);
            view.set_deploy_components(ModelRc::new(VecModel::<SharedString>::default()));
            view.set_deploy_sections(ModelRc::new(VecModel::<MonSecSection>::default()));
            view.set_deploy_charts(ModelRc::new(VecModel::<ChartView>::default()));
            view.set_deploy_traffic_note("".into());
            view.set_deploy_detail_status("".into());
            view.set_deploy_detail_reading(false);
        }
    }

    /// Read the list once, off the UI thread. "Read again" while a read is under way does
    /// nothing: the button is off until it is back.
    pub(super) fn monitoring_deploys_read(self: &Rc<Self>) {
        let deploys = &self.mon.deploys;
        let Some(app_id) = deploys.entered.borrow().clone() else {
            return;
        };
        if deploys.reading.get() {
            return;
        }
        let request = deploys.request.get() + 1;
        deploys.request.set(request);
        deploys.reading.set(true);
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_deploy_reading(true);
            view.set_deploy_failed(false);
            view.set_deploy_status(READING.into());
        }
        let backend = self.backend.clone();
        self.run(
            async move { backend.monitoring_deploys(app_id).await },
            move |app, result| app.monitoring_deploys_done(request, result),
        );
    }

    fn monitoring_deploys_done(&self, request: u64, result: Result<DeploysView, CoreError>) {
        let deploys = &self.mon.deploys;
        // The tab was left or opened for another app meanwhile.
        if request != deploys.request.get() || deploys.entered.borrow().is_none() {
            return;
        }
        deploys.reading.set(false);
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        view.set_deploy_reading(false);
        let read = match result {
            Ok(read) => read,
            Err(error) => {
                // What an earlier read showed stays: it is still what was last seen.
                view.set_deploy_failed(true);
                view.set_deploy_status(said(&error).into());
                return;
            }
        };
        let mut logs = Vec::new();
        let rows: Vec<MonDeploy> = read
            .entries
            .iter()
            .map(|entry| {
                let log = has_build_log(entry).then(|| {
                    logs.push(LogTarget {
                        component_id: entry.component_id.clone(),
                        deployment_id: entry.item.id.clone(),
                        title: plain(&entry.component, NAME_CAP),
                    });
                    logs.len() - 1
                });
                deploy_row(entry, log, &local_offset_ms)
            })
            .collect();
        *deploys.logs.borrow_mut() = logs;
        view.set_deploys(ModelRc::new(VecModel::from(rows)));
        view.set_deploy_gaps(gap_section(&read.gaps));
        view.set_deploy_failed(false);
        view.set_deploy_status(status_text(&read).into());
    }

    /// Show the details of the component at `index` of the picker, or with `None` of the one
    /// that was picked before (the first when that one is gone), and read them.
    pub(super) fn monitoring_deploys_pick(self: &Rc<Self>, index: Option<i32>) {
        let deploys = &self.mon.deploys;
        if deploys.entered.borrow().is_none() || deploys.detail_reading.get() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let place = {
            let components = deploys.components.borrow();
            let place = match index {
                Some(index) => usize::try_from(index).ok(),
                None => deploys
                    .picked
                    .borrow()
                    .as_ref()
                    .and_then(|id| components.iter().position(|(other, _, _)| other == id))
                    .or(Some(0)),
            };
            let names: Vec<SharedString> = components
                .iter()
                .map(|(_, name, _)| name.as_str().into())
                .collect();
            view.set_deploy_components(ModelRc::new(VecModel::from(names)));
            place.filter(|place| *place < components.len())
        };
        let Some(place) = place else { return };
        let (component_id, _, locator) = deploys.components.borrow()[place].clone();
        *deploys.picked.borrow_mut() = Some(component_id.clone());
        view.set_deploy_component(place as i32);

        let offers = offers(&locator);
        // The chart is built anew for every component, so no line of another one stays.
        let window = if offers.traffic {
            let group =
                ChartGroup::new(Style::from_theme(&ui), ui.window().scale_factor(), now_ms());
            let requests = group.add(traffic_spec());
            group.preset(TRAFFIC_SPAN_SECS);
            // The provider is asked on a pick or "Read again", never on a timer.
            group.set_refresh(false, group.range_view().refresh_index);
            view.set_deploy_charts(group.model());
            let window = group.window();
            *deploys.built.borrow_mut() = Some(Built { group, requests });
            window
        } else {
            deploys.built.borrow_mut().take();
            view.set_deploy_charts(ModelRc::new(VecModel::<ChartView>::default()));
            (0, 0)
        };
        view.set_deploy_sections(ModelRc::new(VecModel::<MonSecSection>::default()));
        view.set_deploy_traffic_note("".into());
        if offers == Offers::default() {
            view.set_deploy_detail_status(
                "This provider gives deployments only; they are in the list above.".into(),
            );
            return;
        }
        let request = deploys.detail_request.get() + 1;
        deploys.detail_request.set(request);
        deploys.detail_reading.set(true);
        view.set_deploy_detail_reading(true);
        view.set_deploy_detail_status("Asking the provider about this component...".into());
        let backend = self.backend.clone();
        self.run(
            read_details(backend, component_id, offers, window),
            move |app, result| app.monitoring_deploys_details(request, result),
        );
    }

    fn monitoring_deploys_details(&self, request: u64, result: Result<Details, CoreError>) {
        let deploys = &self.mon.deploys;
        if request != deploys.detail_request.get() || deploys.entered.borrow().is_none() {
            return;
        }
        deploys.detail_reading.set(false);
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        view.set_deploy_detail_reading(false);
        let details = match result {
            Ok(details) => details,
            Err(error) => {
                view.set_deploy_detail_status(said(&error).into());
                return;
            }
        };
        let mut sections = Vec::new();
        if let Some(health) = &details.health {
            sections.push(health_section(health));
        }
        if let Some(domains) = &details.domains {
            sections.push(domain_section(domains));
        }
        if let Some(alerts) = &details.alerts {
            sections.extend(alert_sections(alerts));
        }
        view.set_deploy_sections(ModelRc::new(VecModel::from(sections)));
        if let Some(traffic) = &details.traffic {
            view.set_deploy_traffic_note(traffic_note(traffic).into());
            if let Some(built) = deploys.built.borrow().as_ref() {
                let series = traffic.as_ref().map(traffic_series).unwrap_or_default();
                built.group.set_series(built.requests, series);
            }
        }
        view.set_deploy_detail_status("".into());
    }

    /// The details of this component are the ones the tab shows when it next opens ("Jump to
    /// cause").
    pub(super) fn monitoring_deploys_show(&self, component_id: &str) {
        *self.mon.deploys.picked.borrow_mut() = Some(component_id.to_string());
    }

    /// "Read again": the list, then the details of the picked component.
    pub(super) fn monitoring_deploys_again(self: &Rc<Self>) {
        self.monitoring_deploys_read();
        self.monitoring_deploys_pick(None);
    }

    /// Open the build log of the row that handed back `index`.
    pub(super) fn monitoring_deploys_log(self: &Rc<Self>, index: i32) {
        let deploys = &self.mon.deploys;
        let target = usize::try_from(index).ok().and_then(|index| {
            deploys.logs.borrow().get(index).map(|target| {
                (
                    target.component_id.clone(),
                    target.deployment_id.clone(),
                    target.title.clone(),
                )
            })
        });
        let Some((component_id, deployment_id, title)) = target else {
            return;
        };
        let request = deploys.log_request.get() + 1;
        deploys.log_request.set(request);
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_build_log_title(format!("Build log of {title}").into());
            view.set_build_log_status("Asking the provider for the build log...".into());
            view.set_build_log_lines(ModelRc::new(VecModel::<MonLogLine>::default()));
            view.set_dialog("build-log".into());
        }
        let backend = self.backend.clone();
        self.run(
            async move {
                backend
                    .monitoring_build_log(component_id, deployment_id)
                    .await
            },
            move |app, result| app.monitoring_deploys_log_done(request, result),
        );
    }

    fn monitoring_deploys_log_done(
        &self,
        request: u64,
        result: Result<Fetched<Vec<LogEntry>>, CoreError>,
    ) {
        // The dialog was closed or another log opened meanwhile.
        if request != self.mon.deploys.log_request.get() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        match result {
            Ok(Ok(entries)) => {
                view.set_build_log_status(log_status(entries.len()).into());
                let lines = log_lines(&entries, &local_offset_ms);
                view.set_build_log_lines(ModelRc::new(VecModel::from(lines)));
            }
            Ok(Err(gap)) => view.set_build_log_status(unavailable(&gap).into()),
            Err(error) => view.set_build_log_status(said(&error).into()),
        }
    }

    /// The build log dialog closed: its lines are dropped, and an answer still on its way.
    pub(super) fn monitoring_deploys_log_closed(&self) {
        let deploys = &self.mon.deploys;
        deploys.log_request.set(deploys.log_request.get() + 1);
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Monitoring>()
                .set_build_log_lines(ModelRc::new(VecModel::<MonLogLine>::default()));
        }
    }
}
