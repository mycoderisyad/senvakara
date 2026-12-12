//! The Overview tab of one app: every component with its state and values, and the totals of
//! the app. A value that is missing says why, and the sentence under the row names the next
//! step.

use std::rc::Rc;

use senvakara_app::monitoring::{ComponentRecord, ComponentUse};
use slint::{ComponentHandle, ModelRc};

use crate::confirm::{Pending, Question};
use crate::inventory::friendly;
use crate::{App, MonComponent, Monitoring, StatView};

use super::chart::{stat_view, Style, Unit};
use super::ring::{app_key, Rings, Signal, LIVE_WINDOW_MS};
use super::status::{HostNote, Reading};
use super::table::{cell_view, Cell};
use super::wording::{
    a_or_an, bytes, count, has_resource_use, kind_label, percent, plain, scan_adds, sentence,
    NAME_CAP,
};
use super::{now_ms, sync_rows, Page};

/// What a bare process's numbers are, said wherever they are shown.
const APPROXIMATE: &str = "Approximate: a bare process has no cgroup of its own, so its \
                           numbers are the sum over its process tree.";

/// One component of the open app, in words.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) kind: &'static str,
    pub(super) host: String,
    pub(super) reading: Reading,
    pub(super) cpu: Cell,
    pub(super) memory: Cell,
    pub(super) pids: Cell,
    pub(super) restarts: Cell,
    pub(super) approximate: bool,
    /// Why a value is missing and what to do; empty when everything was read.
    pub(super) note: String,
}

/// What the last read says about `component`. A component that has no resource use of its
/// own (a site, an endpoint, a hosted deployment) is not measured, whatever its host does.
pub(super) fn reading(
    component: &ComponentRecord,
    latest: Option<&ComponentUse>,
    note: Option<&HostNote>,
) -> Reading {
    if component.host_id.is_none() || !has_resource_use(&component.kind) {
        return Reading::NotMeasured;
    }
    Reading::of(latest, note)
}

/// Why a cell has no value, in a few words under "Not available".
fn short_reason(reading: Reading) -> &'static str {
    match reading {
        Reading::Running => "not reported by the host",
        Reading::Gone => "the component is gone",
        Reading::NotSupported => "not supported on this host",
        Reading::NoAccess => "the SSH user may not read it",
        Reading::NotMeasured => "not measured for this kind",
        Reading::Unreachable => "the host did not answer",
        Reading::Skipped => "the host is not read",
        Reading::Waiting => "waiting for the first read",
    }
}

/// The sentence under a row: why its values are missing and what to do next.
fn note_for(
    component: &ComponentRecord,
    reading: Reading,
    latest: Option<&ComponentUse>,
    host: Option<&HostNote>,
) -> String {
    let said = latest
        .and_then(|latest| latest.reason.as_deref())
        .map(sentence)
        .unwrap_or_default();
    match reading {
        Reading::Running => String::new(),
        Reading::Gone if component.kind == "service.container" => {
            "The container was recreated: scan the host again.".to_string()
        }
        Reading::Gone => format!("{said} Scan the host again, or remove this component.")
            .trim()
            .to_string(),
        Reading::NotSupported => {
            "Per-app resource use is not supported on this host (cgroup v1).".to_string()
        }
        Reading::NoAccess if said.is_empty() => {
            "The SSH user may not read this component. Give it access, or remove the component."
                .to_string()
        }
        Reading::NoAccess => said,
        Reading::NotMeasured => {
            let kind = kind_label(&component.kind).to_lowercase();
            format!("{} {kind} has no CPU or memory of its own.", a_or_an(&kind))
        }
        Reading::Unreachable => match host {
            Some(HostNote::Failed {
                reason,
                retry_in_secs,
            }) => format!("{} Trying again in {retry_in_secs} s.", sentence(reason)),
            _ => "The host did not answer.".to_string(),
        },
        Reading::Skipped => match host {
            Some(HostNote::Skipped(reason)) => sentence(reason),
            _ => "The host is not read.".to_string(),
        },
        Reading::Waiting => "Waiting for the first read of its host.".to_string(),
    }
}

/// One component of the open app from its record, the name of its host, its newest values
/// and the note of its host.
pub(super) fn line(
    component: &ComponentRecord,
    host_name: Option<&str>,
    latest: Option<&ComponentUse>,
    host: Option<&HostNote>,
) -> Line {
    let reading = reading(component, latest, host);
    let measured = latest.filter(|_| reading == Reading::Running);
    let missing = || Cell::missing(short_reason(reading));
    let approximate = measured.is_some_and(|latest| latest.approximate);
    let mut note = note_for(component, reading, latest, host);
    if approximate {
        note = APPROXIMATE.to_string();
    }
    Line {
        id: component.id.clone(),
        name: plain(&component.name, NAME_CAP),
        kind: kind_label(&component.kind),
        host: match (&component.host_id, host_name) {
            (None, _) => "Not on a host".to_string(),
            (Some(_), Some(name)) => plain(name, NAME_CAP),
            (Some(_), None) => "A host that was removed".to_string(),
        },
        reading,
        cpu: measured
            .and_then(|latest| latest.cpu_percent)
            .map_or_else(missing, |value| Cell::of(value, percent(value))),
        memory: measured
            .and_then(|latest| latest.memory_bytes)
            .map_or_else(missing, |value| Cell::of(value as f64, bytes(value))),
        pids: measured
            .and_then(|latest| latest.pids)
            .map_or_else(missing, |value| Cell::of(value as f64, value.to_string())),
        // The live read does not count restarts; the agent will (MONITORING section 4).
        restarts: Cell::missing("needs the agent"),
        approximate,
        note,
    }
}

/// Why the totals of an app are not the whole app; empty when every component was measured.
pub(super) fn totals_note(lines: &[Line]) -> String {
    let measurable = lines
        .iter()
        .filter(|line| line.reading != Reading::NotMeasured)
        .count();
    let measured = lines
        .iter()
        .filter(|line| line.reading == Reading::Running)
        .count();
    let mut notes = Vec::new();
    if measurable == 0 && !lines.is_empty() {
        notes.push("No component of this app runs on a host, so there is nothing to add up.");
    }
    let partial = format!(
        "The totals cover {measured} of {}: the rows below say why the others are missing.",
        count(measurable, "component", "components")
    );
    if measured < measurable {
        notes.push(&partial);
    }
    if lines.iter().any(|line| line.approximate) {
        notes.push("They include a bare process, whose numbers are approximate.");
    }
    notes.join(" ")
}

fn line_view(line: &Line) -> MonComponent {
    MonComponent {
        id: line.id.as_str().into(),
        name: line.name.as_str().into(),
        kind: line.kind.into(),
        host: line.host.as_str().into(),
        tone: line.reading.tone().into(),
        status: line.reading.word().into(),
        cpu: cell_view(&line.cpu),
        memory: cell_view(&line.memory),
        pids: cell_view(&line.pids),
        restarts: cell_view(&line.restarts),
        approximate: line.approximate,
        note: line.note.as_str().into(),
    }
}

/// The tiles of an app's totals over the live window, each with its sparkline.
fn tiles(rings: &Rings, app_id: &str, style: &Style, scale: f32) -> Vec<StatView> {
    let now = now_ms();
    let window = (now - LIVE_WINDOW_MS, now);
    let key = app_key(app_id);
    [
        ("CPU", Unit::Percent, Signal::Cpu),
        ("Memory", Unit::Bytes, Signal::Memory),
        ("Processes", Unit::Count, Signal::Pids),
    ]
    .into_iter()
    .map(|(label, unit, signal)| {
        let series = rings.series(&key, signal, label, 0);
        let mut tile = stat_view(label, unit, &series, window, "", style, scale);
        if !tile.empty.is_empty() {
            tile.empty = "No reading yet.".into();
        }
        tile
    })
    .collect()
}

impl App {
    /// The lines of the open app's components, in the order they were added.
    pub(super) fn monitoring_lines(&self, app_id: &str) -> Vec<Line> {
        let live = self.mon.live.borrow();
        let hosts = self.mon.hosts.borrow();
        self.mon
            .components
            .borrow()
            .iter()
            .filter(|component| component.app_id == app_id)
            .map(|component| {
                let host = component.host_id.as_deref();
                line(
                    component,
                    host.and_then(|id| hosts.iter().find(|host| host.host_id == id))
                        .map(|host| host.name.as_str()),
                    live.latest.get(&component.id),
                    host.and_then(|id| live.notes.get(id)),
                )
            })
            .collect()
    }

    /// Fill the Overview tab of the open app.
    pub(super) fn monitoring_publish_overview(&self, app_id: &str, lines: &[Line]) {
        let Some(ui) = self.ui.upgrade() else { return };
        let style = Style::from_theme(&ui);
        let scale = ui.window().scale_factor();
        let totals = tiles(&self.mon.live.borrow().rings, app_id, &style, scale);
        sync_rows(&self.mon.total_model, totals);
        let rows: Vec<MonComponent> = lines
            .iter()
            .map(|line| {
                let mut row = line_view(line);
                // A web endpoint and an error project are not read from a host: what the
                // hub said of them stands in for "Not measured".
                if let Some(facts) = self.monitoring_hub_facts(&line.id) {
                    row.tone = facts.tone.into();
                    row.status = facts.word.into();
                    if !facts.note.is_empty() {
                        row.note = facts.note.into();
                    }
                }
                row
            })
            .collect();
        sync_rows(&self.mon.component_model, rows);
        ui.global::<Monitoring>()
            .set_totals_note(totals_note(lines).into());
    }

    /// Ask before a component leaves its app.
    pub(super) fn monitoring_remove_component(self: &Rc<Self>, id: String) {
        let components = self.mon.components.borrow();
        let Some(component) = components.iter().find(|component| component.id == id) else {
            return;
        };
        let name = plain(&component.name, NAME_CAP);
        let body = if scan_adds(&component.kind) {
            "Monitoring stops showing it here. Nothing on the host is changed, and a scan can \
             add it again."
        } else {
            "Monitoring stops showing it here. Nothing on a host is changed."
        };
        self.ask(
            Question {
                title: format!("Remove {name} from this app?"),
                body: body.to_string(),
                confirm: "Remove component".to_string(),
                danger: true,
            },
            Pending::RemoveMonitoringComponent(id.clone()),
        );
    }

    pub(crate) fn monitoring_remove_component_confirmed(self: &Rc<Self>, id: String) {
        match self.backend.monitoring_remove_component(id) {
            Ok(()) => self.monitoring_set_error(""),
            Err(error) => self.monitoring_set_error(&friendly(&error)),
        }
        self.monitoring_reload();
    }

    /// The models the Overview draws, handed to the view once.
    pub(super) fn monitoring_overview_models(&self, view: &Monitoring<'_>) {
        view.set_totals(ModelRc::from(self.mon.total_model.clone()));
        view.set_components(ModelRc::from(self.mon.component_model.clone()));
    }

    /// Whether the open page is this app.
    pub(super) fn monitoring_shows_app(&self, app_id: &str) -> bool {
        matches!(&*self.mon.page.borrow(), Page::App(id) if id == app_id)
    }
}

#[cfg(test)]
mod tests;
