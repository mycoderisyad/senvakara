//! The history of the open check: its states as a bar, its response times as a chart, its
//! availability and its incidents, all for one time range.
//!
//! The hub is asked when a check is opened, when another range is picked, on "Read again"
//! and for older incidents; one read at a time, its parts one after the other. Zooming or
//! panning the chart only moves the picture: it asks the hub nothing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{
    AvailabilityAnswer, IncidentRow, IncidentsPage, ResultsTier, ResultsView,
};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{App, ChartView, HubIncident, MonHub, StateBarView};

use super::super::chart::{local_offset_ms, state_bar_view, ChartGroup, ChartSpec, Style, Unit};
use super::super::now_ms;
use super::super::wording::said;
use super::words::{
    availability_text, history_note, incident_row, intervals, response_series, RANGES,
};

const READING: &str = "Asking the hub for the history...";
/// Incidents asked for at a time.
const INCIDENT_PAGE: u32 = 50;

/// The chart of the open check.
struct Built {
    group: Rc<ChartGroup>,
}

#[derive(Default)]
pub(super) struct History {
    /// The check whose history is shown.
    open: RefCell<Option<String>>,
    /// The picked range: a place in [`RANGES`].
    range: Cell<usize>,
    /// Bumped by every read and when the history closes: an older answer is dropped.
    request: Cell<u64>,
    reading: Cell<bool>,
    built: RefCell<Option<Built>>,
    incidents: RefCell<Vec<IncidentRow>>,
    /// Where the next page of incidents starts; `None` when there is none.
    next_before: Cell<Option<i64>>,
}

impl History {
    pub(super) fn open(&self) -> Option<String> {
        self.open.borrow().clone()
    }
}

/// What one read of a history brings.
type Read = (ResultsView, AvailabilityAnswer, IncidentsPage);

impl App {
    /// The group of the chart on screen, for the chart's own callbacks.
    pub(in crate::monitoring) fn monitoring_uptime_group(&self) -> Option<Rc<ChartGroup>> {
        self.mon
            .uptime
            .history
            .built
            .borrow()
            .as_ref()
            .map(|built| built.group.clone())
    }

    /// A click on a check: open its history, or close the one that is open.
    pub(super) fn monitoring_uptime_toggle(self: &Rc<Self>, id: &str) {
        let history = &self.mon.uptime.history;
        let was_open = history.open.borrow().as_deref() == Some(id);
        self.monitoring_uptime_close();
        if !was_open && self.monitoring_uptime_check(id).is_some() {
            *history.open.borrow_mut() = Some(id.to_string());
            self.monitoring_uptime_history_read();
        }
        self.monitoring_uptime_publish();
    }

    /// Close the open history: its chart, its rows and its reads go.
    pub(super) fn monitoring_uptime_close(&self) {
        let uptime = &self.mon.uptime;
        let history = &uptime.history;
        history.request.set(history.request.get() + 1);
        history.reading.set(false);
        history.incidents.borrow_mut().clear();
        history.next_before.set(None);
        let had_chart = history.built.borrow_mut().take().is_some();
        if history.open.borrow_mut().take().is_none() && !had_chart {
            return;
        }
        uptime.incident_model.set_vec(Vec::new());
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<MonHub>();
            view.set_open("".into());
            view.set_charts(ModelRc::new(VecModel::<ChartView>::default()));
            view.set_bar(StateBarView::default());
            view.set_availability("".into());
            view.set_detail_status("".into());
            view.set_detail_reading(false);
            view.set_incidents_note("".into());
            view.set_incidents_more(false);
        }
    }

    /// Another range was picked for the open history.
    pub(super) fn monitoring_uptime_range(self: &Rc<Self>, index: i32) {
        let history = &self.mon.uptime.history;
        let Some(index) = usize::try_from(index).ok().filter(|i| *i < RANGES.len()) else {
            return;
        };
        if history.reading.get() || index == history.range.replace(index) {
            return;
        }
        self.monitoring_uptime_history_read();
    }

    /// Read the results, the availability and the newest incidents of the open check for the
    /// picked range, which ends now.
    pub(super) fn monitoring_uptime_history_read(self: &Rc<Self>) {
        let history = &self.mon.uptime.history;
        let Some(check_id) = history.open() else {
            return;
        };
        let Some(ui) = self.ui.upgrade() else { return };
        let request = history.request.get() + 1;
        history.request.set(request);
        history.reading.set(true);
        let view = ui.global::<MonHub>();
        view.set_range(history.range.get() as i32);
        view.set_detail_reading(true);
        view.set_detail_status(READING.into());
        let to_ms = now_ms();
        let from_ms = to_ms - RANGES[history.range.get()].1 * 1000;
        let backend = self.backend.clone();
        self.run(
            async move {
                let results = backend
                    .monitoring_hub_results(check_id.clone(), from_ms, to_ms, ResultsTier::Auto)
                    .await?;
                let availability = backend
                    .monitoring_hub_availability(check_id.clone(), from_ms, to_ms)
                    .await?;
                let incidents = backend
                    .monitoring_hub_incidents(Some(check_id), None, INCIDENT_PAGE)
                    .await?;
                Ok((results, availability, incidents))
            },
            move |app, result| {
                app.monitoring_uptime_history_loaded(request, (from_ms, to_ms), result)
            },
        );
    }

    fn monitoring_uptime_history_loaded(
        self: &Rc<Self>,
        request: u64,
        (from_ms, to_ms): (i64, i64),
        result: Result<Read, CoreError>,
    ) {
        let uptime = &self.mon.uptime;
        let history = &uptime.history;
        if request != history.request.get() {
            return;
        }
        history.reading.set(false);
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<MonHub>();
        view.set_detail_reading(false);
        let (results, availability, incidents) = match result {
            Ok(read) => read,
            Err(error) => {
                view.set_detail_status(said(&error).into());
                return;
            }
        };
        let check = history
            .open()
            .and_then(|id| self.monitoring_uptime_check(&id));
        let interval_ms = check.map_or(60_000, |check| i64::from(check.spec.interval_secs) * 1000);
        view.set_detail_status(history_note(&results).into());
        view.set_bar(state_bar_view(
            "State of the check over the range",
            &intervals(&results, interval_ms, to_ms),
            from_ms,
            to_ms,
            &local_offset_ms,
        ));
        view.set_availability(availability_text(&availability, &local_offset_ms).into());

        // A group cannot change its window's length without its presets, so every read
        // builds the chart anew for the range it was read for.
        let group = ChartGroup::new(Style::from_theme(&ui), ui.window().scale_factor(), to_ms);
        let response = group.add(ChartSpec {
            title: "Response time".into(),
            unit: Unit::Millis,
            empty: "No response time in this range.".into(),
            ..ChartSpec::default()
        });
        group.set_refresh(false, group.range_view().refresh_index);
        group.absolute_ms(from_ms, to_ms);
        group.set_oldest(Some(from_ms));
        group.set_series(response, response_series(&results, interval_ms));
        view.set_charts(group.model());
        *history.built.borrow_mut() = Some(Built { group });

        *history.incidents.borrow_mut() = incidents.incidents;
        history.next_before.set(incidents.next_before_id);
        self.monitoring_uptime_incidents_publish();
    }

    fn monitoring_uptime_incidents_publish(&self) {
        let uptime = &self.mon.uptime;
        let history = &uptime.history;
        let now = now_ms();
        let incidents = history.incidents.borrow();
        let rows: Vec<HubIncident> = incidents
            .iter()
            .map(|incident| incident_row(incident, now, &local_offset_ms))
            .collect();
        uptime.incident_model.set_vec(rows);
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<MonHub>();
            view.set_incidents_note(
                if incidents.is_empty() {
                    "This check has no incident on record."
                } else {
                    ""
                }
                .into(),
            );
            view.set_incidents_more(history.next_before.get().is_some());
        }
    }

    /// "Older incidents": the next page of the open check's incidents.
    pub(super) fn monitoring_uptime_incidents_next(self: &Rc<Self>) {
        let history = &self.mon.uptime.history;
        let (Some(check_id), Some(before)) = (history.open(), history.next_before.get()) else {
            return;
        };
        if history.reading.get() {
            return;
        }
        let request = history.request.get() + 1;
        history.request.set(request);
        history.reading.set(true);
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<MonHub>().set_detail_reading(true);
        }
        let backend = self.backend.clone();
        self.run(
            async move {
                backend
                    .monitoring_hub_incidents(Some(check_id), Some(before), INCIDENT_PAGE)
                    .await
            },
            move |app, result| {
                let history = &app.mon.uptime.history;
                if request != history.request.get() {
                    return;
                }
                history.reading.set(false);
                let Some(ui) = app.ui.upgrade() else { return };
                let view = ui.global::<MonHub>();
                view.set_detail_reading(false);
                match result {
                    Ok(page) => {
                        history.incidents.borrow_mut().extend(page.incidents);
                        history.next_before.set(page.next_before_id);
                        app.monitoring_uptime_incidents_publish();
                    }
                    Err(error) => view.set_detail_status(said(&error).into()),
                }
            },
        );
    }
}
