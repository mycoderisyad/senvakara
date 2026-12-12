//! The Access tab of one app (MON-IMPL-19): requests, status classes, response times and the
//! busiest paths and clients of its web server sites over a time range, counted from their
//! access logs.
//!
//! The logs are read when the tab opens, when its time range changes and on "Read again";
//! never on a timer, and only one read runs at a time. Nothing of a read outlives the tab.
//! A log format without response times shows the offer to switch them on and no invented
//! number.

mod report;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use senvakara_app::monitoring::{AccessView, LogScope, NamedFile};
use senvakara_app::CoreError;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{App, ChartView, MonBarList, MonLogSource, Monitoring, StatView, TimeRangeView};

use super::chart::{local_offset_ms, ChartGroup, ChartSpec, Style, Unit};
use super::tabs::{Tab, SITE_KIND};
use super::wording::{plain, said, sentence};
use super::{now_ms, Page};

use self::report::{
    latency_series, lists, log_row, request_series, summary, times_sentence, totals,
};

/// What the tab says when the app has no site whose log it could read.
const NO_SITE: &str = "This app has no web server site with an access log. Add an nginx or \
                       Caddy site on the Overview tab.";
/// What the tab says when every log of the read was unreadable.
const NONE_READ: &str = "No access log could be read. Each log below says why.";

/// The longest offer to switch response times on: it carries a line of web server
/// configuration to copy, which a sentence's cap would cut.
const HINT_CAP: usize = 800;

/// The charts of the tab and the range they share.
struct Built {
    group: Rc<ChartGroup>,
    requests: i32,
    latency: i32,
}

#[derive(Default)]
pub(super) struct Access {
    /// The app whose Access tab is on screen.
    entered: RefCell<Option<String>>,
    built: RefCell<Option<Built>>,
    /// Bumped by every read and when the tab is left: an answer to an older read is dropped.
    request: Cell<u64>,
    reading: Cell<bool>,
    /// The range changed while a read was under way: read again when it is back.
    again: Cell<bool>,
    /// The tab itself moves the range to now before a read; that is not a change by the user.
    ticking: Cell<bool>,
}

fn request_spec() -> ChartSpec {
    ChartSpec {
        title: "Requests by status class".into(),
        unit: Unit::Count,
        empty: "No request in this time range.".into(),
        ..ChartSpec::default()
    }
}

fn latency_spec() -> ChartSpec {
    ChartSpec {
        title: "Response time".into(),
        unit: Unit::Millis,
        empty: "No response time is logged, so there is nothing to draw here.".into(),
        ..ChartSpec::default()
    }
}

/// The named files of the app's sites: only those are access logs.
fn site_files(named: Vec<NamedFile>, sites: &[String]) -> Vec<NamedFile> {
    named
        .into_iter()
        .filter(|file| sites.contains(&file.component_id))
        .collect()
}

/// The sentences under the tiles: the response times, then what the backend notes about the
/// read.
fn note_lines(times: String, notes: &[String]) -> Vec<SharedString> {
    std::iter::once(times)
        .chain(notes.iter().map(|note| sentence(note)))
        .filter(|line| !line.is_empty())
        .map(SharedString::from)
        .collect()
}

impl App {
    /// The app whose Access tab is the page in front.
    fn monitoring_access_app(&self) -> Option<String> {
        if !self.mon.shown.get() || self.mon.tab.get() != Tab::Access {
            return None;
        }
        match &*self.mon.page.borrow() {
            Page::App(id) => Some(id.clone()),
            _ => None,
        }
    }

    /// The time range and charts of the tab, while it is on screen.
    pub(super) fn monitoring_access_group(&self) -> Option<Rc<ChartGroup>> {
        self.mon
            .access
            .built
            .borrow()
            .as_ref()
            .map(|built| built.group.clone())
    }

    /// Open or leave the tab to match what is on screen. Called whenever the page or the tab
    /// changes; cheap when nothing did.
    pub(super) fn monitoring_access_sync(self: &Rc<Self>) {
        let Some(app_id) = self.monitoring_access_app() else {
            self.monitoring_access_leave();
            return;
        };
        let access = &self.mon.access;
        if access.entered.borrow().as_deref() == Some(app_id.as_str()) {
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        self.monitoring_access_leave();
        *access.entered.borrow_mut() = Some(app_id);
        let group = ChartGroup::new(Style::from_theme(&ui), ui.window().scale_factor(), now_ms());
        let built = Built {
            requests: group.add(request_spec()),
            latency: group.add(latency_spec()),
            group: group.clone(),
        };
        // The logs are read when the range changes or on "Read again", never on a timer.
        group.set_refresh(false, group.range_view().refresh_index);
        let app = Rc::downgrade(self);
        group.on_range_changed(move || {
            if let Some(app) = app.upgrade() {
                app.monitoring_access_range_changed();
            }
        });
        let view = ui.global::<Monitoring>();
        view.set_access_charts(group.model());
        view.set_access_range(group.range_view());
        *access.built.borrow_mut() = Some(built);
        self.monitoring_access_read();
    }

    /// The tab left the screen: nothing of its read is kept, and an answer still on its way
    /// is dropped.
    pub(super) fn monitoring_access_leave(&self) {
        let access = &self.mon.access;
        if access.entered.borrow_mut().take().is_none() {
            return;
        }
        access.request.set(access.request.get() + 1);
        access.reading.set(false);
        access.again.set(false);
        access.built.borrow_mut().take();
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_access_charts(ModelRc::new(VecModel::<ChartView>::default()));
            view.set_access_range(TimeRangeView::default());
            self.monitoring_access_clear(&view);
            view.set_access_status("".into());
            view.set_access_failed(false);
            view.set_access_reading(false);
        }
    }

    fn monitoring_access_clear(&self, view: &Monitoring) {
        view.set_access_totals(ModelRc::new(VecModel::<StatView>::default()));
        view.set_access_lists(ModelRc::new(VecModel::<MonBarList>::default()));
        view.set_access_logs(ModelRc::new(VecModel::<MonLogSource>::default()));
        view.set_access_notes(ModelRc::new(VecModel::<SharedString>::default()));
        view.set_access_hint("".into());
    }

    fn monitoring_access_range_changed(self: &Rc<Self>) {
        let (Some(ui), Some(group)) = (self.ui.upgrade(), self.monitoring_access_group()) else {
            return;
        };
        ui.global::<Monitoring>()
            .set_access_range(group.range_view());
        if !self.mon.access.ticking.get() {
            self.monitoring_access_read();
        }
    }

    /// Read the access logs of the app's sites for the range on screen, off the UI thread.
    /// While a read is under way, another is only noted and starts when that one is back.
    pub(super) fn monitoring_access_read(self: &Rc<Self>) {
        let access = &self.mon.access;
        let (Some(app_id), Some(group)) = (
            access.entered.borrow().clone(),
            self.monitoring_access_group(),
        ) else {
            return;
        };
        if access.reading.get() {
            access.again.set(true);
            return;
        }
        // A live range follows the clock only when asked: the read goes up to now.
        access.ticking.set(true);
        group.tick(now_ms());
        access.ticking.set(false);
        let (from_ms, to_ms) = group.window();
        let (start, end) = (from_ms.div_euclid(1_000), to_ms.div_euclid(1_000) + 1);
        let sites: Vec<String> = self
            .mon
            .components
            .borrow()
            .iter()
            .filter(|component| component.app_id == app_id && component.kind == SITE_KIND)
            .map(|component| component.id.clone())
            .collect();
        let named = site_files(self.monitoring_named_files(), &sites);
        let request = access.request.get() + 1;
        access.request.set(request);
        access.reading.set(true);
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_access_reading(true);
            view.set_access_failed(false);
            view.set_access_status("Reading the access logs...".into());
        }
        let backend = self.backend.clone();
        let scope = LogScope::App { app_id };
        self.run(
            async move { backend.monitoring_access(scope, start, end, named).await },
            move |app, result| app.monitoring_access_done(request, result),
        );
    }

    fn monitoring_access_done(
        self: &Rc<Self>,
        request: u64,
        result: Result<AccessView, CoreError>,
    ) {
        let access = &self.mon.access;
        // The tab was left or opened for another app meanwhile.
        if request != access.request.get() || access.entered.borrow().is_none() {
            return;
        }
        access.reading.set(false);
        if access.again.take() {
            // The range moved on while this was read: what came back is already out of date.
            self.monitoring_access_read();
            return;
        }
        self.monitoring_access_publish(result);
    }

    /// Draw what a read gave, or say why it gave nothing.
    fn monitoring_access_publish(&self, result: Result<AccessView, CoreError>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        view.set_access_reading(false);
        let read = match result {
            Ok(read) => read,
            Err(error) => {
                view.set_access_failed(true);
                view.set_access_status(said(&error).into());
                return;
            }
        };
        let hosts = self.mon.hosts.borrow();
        let host_name = |id: &str| {
            hosts
                .iter()
                .find(|host| host.host_id == id)
                .map_or_else(|| id.to_string(), |host| host.name.clone())
        };
        let logs: Vec<MonLogSource> = read
            .logs
            .iter()
            .map(|log| log_row(log, &host_name(&log.host_id)))
            .collect();
        let no_log = logs.is_empty();
        view.set_access_logs(ModelRc::new(VecModel::from(logs)));
        let hint = read.hint.as_deref().unwrap_or_default();
        view.set_access_hint(plain(hint, HINT_CAP).into());
        view.set_access_failed(false);
        let built = self.mon.access.built.borrow();
        let charts = built
            .as_ref()
            .map(|built| (built.group.clone(), built.requests, built.latency));
        drop(built);
        let Some(report) = &read.report else {
            view.set_access_totals(ModelRc::new(VecModel::<StatView>::default()));
            view.set_access_lists(ModelRc::new(VecModel::<MonBarList>::default()));
            view.set_access_notes(ModelRc::new(VecModel::from(note_lines(
                String::new(),
                &read.notes,
            ))));
            view.set_access_status(if no_log { NO_SITE } else { NONE_READ }.into());
            if let Some((group, requests, latency)) = charts {
                group.set_series(requests, Vec::new());
                group.set_series(latency, Vec::new());
            }
            return;
        };
        let offset = local_offset_ms;
        view.set_access_status(summary(report, &offset).into());
        view.set_access_totals(ModelRc::new(VecModel::from(totals(report))));
        view.set_access_lists(ModelRc::new(VecModel::from(lists(report))));
        view.set_access_notes(ModelRc::new(VecModel::from(note_lines(
            times_sentence(report),
            &read.notes,
        ))));
        if let Some((group, requests, latency)) = charts {
            group.set_series(requests, request_series(report));
            group.set_series(latency, latency_series(report));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_named_files_of_the_apps_sites_are_read_as_access_logs() {
        let file = |component: &str, path: &str| NamedFile {
            component_id: component.into(),
            path: path.into(),
        };
        let named = vec![
            file("site", "/var/log/nginx/shop.log"),
            file("worker", "/var/log/worker.log"),
            file("other-site", "/var/log/nginx/blog.log"),
        ];
        let kept = site_files(named, &["site".to_string()]);
        assert_eq!(kept, [file("site", "/var/log/nginx/shop.log")]);
    }

    #[test]
    fn the_notes_are_sentences_and_leave_out_what_is_empty() {
        let notes = ["The previous rotation is gzip and is not read agentless".to_string()];
        let lines: Vec<String> = note_lines(String::new(), &notes)
            .iter()
            .map(SharedString::to_string)
            .collect();
        assert_eq!(
            lines,
            ["The previous rotation is gzip and is not read agentless."]
        );
        assert_eq!(note_lines("Response time: 1 ms.".into(), &[]).len(), 1);
        assert!(note_lines(String::new(), &[]).is_empty());
    }

    #[test]
    fn each_chart_says_why_it_is_empty() {
        assert!(!request_spec().empty.is_empty());
        assert!(latency_spec()
            .empty
            .starts_with("No response time is logged"));
        assert_eq!(latency_spec().unit, Unit::Millis);
    }
}
