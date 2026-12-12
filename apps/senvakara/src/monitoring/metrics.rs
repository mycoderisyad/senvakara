//! The Metrics tab of one app (MON-IMPL-21, MON-IMPL-40): the charts of one component at a
//! time, all under one time range.
//!
//! The charts show what the section's watch delivered since it opened (`ring`), and before
//! that what the agent of the component's host kept (`history`), when it has one. Nothing they
//! show outlives the section. One [`ChartGroup`] owns their range; it is built anew when
//! another component or app is shown, since a group cannot drop a chart. Four charts are on
//! screen at once, well inside the group's budget.

use std::cell::RefCell;
use std::rc::Rc;

use senvakara_app::monitoring::ComponentRecord;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{App, ChartView, Monitoring, TimeRangeView};

use super::chart::{ChartGroup, ChartSpec, Series, Style, Unit};
use super::history::{self, History, Reach, REACH_MS};
use super::ring::{Rings, Signal, LIVE_WINDOW_MS};
use super::tabs::Tab;
use super::wording::{has_resource_use, plain, NAME_CAP};
use super::{now_ms, Page};

/// What a chart says while it has no sample.
const EMPTY: &str = "No reading yet. Values appear here while Monitoring is open. History \
                     needs the agent.";

/// The charts on screen and what they were built for.
struct Built {
    app_id: String,
    component_id: String,
    group: Rc<ChartGroup>,
    cpu: i32,
    memory: i32,
    pids: i32,
    disk: i32,
    /// The memory limit the Memory chart draws as its threshold.
    limit: Option<u64>,
}

#[derive(Default)]
pub(super) struct Charts {
    built: RefCell<Option<Built>>,
    /// The component the user picked; empty or stale means the first one.
    picked: RefCell<String>,
    /// What the agent kept for the charts on screen.
    pub(super) history: History,
}

/// The components of an app that have charts: services on a host, in the order of the app.
pub(super) fn charted<'a>(
    components: &'a [ComponentRecord],
    app_id: &str,
) -> Vec<&'a ComponentRecord> {
    components
        .iter()
        .filter(|component| {
            component.app_id == app_id
                && component.host_id.is_some()
                && has_resource_use(&component.kind)
        })
        .collect()
}

/// The component to show: the picked one while the app still has it, else the first.
pub(super) fn shown<'a>(
    charted: &[&'a ComponentRecord],
    picked: &str,
) -> Option<&'a ComponentRecord> {
    charted
        .iter()
        .find(|component| component.id == picked)
        .or(charted.first())
        .copied()
}

/// What the Memory chart shows; the limit of the container or unit is its threshold line.
pub(super) fn memory_spec(limit: Option<u64>) -> ChartSpec {
    ChartSpec {
        title: "Memory".into(),
        unit: Unit::Bytes,
        fill: true,
        threshold: limit.map(|limit| limit as f64),
        empty: EMPTY.into(),
        ..ChartSpec::default()
    }
}

/// The other three charts: CPU, processes and disk.
pub(super) fn specs() -> [ChartSpec; 3] {
    let spec = |title: &str, unit: Unit, fill: bool| ChartSpec {
        title: title.into(),
        unit,
        fill,
        empty: EMPTY.into(),
        ..ChartSpec::default()
    };
    [
        spec("CPU (percent of one core)", Unit::Percent, true),
        spec("Processes", Unit::Count, false),
        spec("Disk read and write", Unit::BytesPerSec, false),
    ]
}

/// The longest preset the live window can fill, in seconds, and why the longer ones cannot be
/// picked: `(0, "")` when the host keeps history and every preset can.
pub(super) fn preset_lock(reach: &Reach) -> (i32, String) {
    match reach {
        Reach::Available => (0, String::new()),
        other => ((LIVE_WINDOW_MS / 1000) as i32, other.locked_reason()),
    }
}

/// How far back a pan or a zoom may go: as far as the agent keeps anything when the host has
/// one, else to the oldest live sample.
pub(super) fn oldest_ms(reach: &Reach, now_ms: i64, live_oldest: Option<i64>) -> Option<i64> {
    match reach {
        Reach::Available => Some(now_ms - REACH_MS),
        _ => live_oldest,
    }
}

/// What the charts hold and what they do not.
pub(super) fn note(interval_secs: u64) -> String {
    let every = if interval_secs == 0 {
        String::new()
    } else {
        format!(", read every {interval_secs} s")
    };
    format!(
        "These charts hold the last {} minutes{every} while Monitoring is open, and are \
         forgotten when you leave. History needs the agent.",
        LIVE_WINDOW_MS / 60_000
    )
}

/// The lines of one chart from the ring of `key`, with the usual time between two samples,
/// each after what `history` holds for it.
fn lines(
    rings: &Rings,
    key: &str,
    signals: &[(Signal, &str)],
    interval_ms: i64,
    history: &History,
) -> Vec<Series> {
    signals
        .iter()
        .enumerate()
        .map(|(colour, (signal, label))| {
            let mut series = Series {
                interval_ms,
                ..rings.series(key, *signal, label, colour)
            };
            history.extend(*signal, &mut series);
            series
        })
        .collect()
}

impl App {
    /// Whether the Metrics tab of an app is the page in front.
    fn monitoring_metrics_shown(&self) -> Option<String> {
        if !self.mon.shown.get() || self.mon.tab.get() != Tab::Metrics {
            return None;
        }
        match &*self.mon.page.borrow() {
            Page::App(id) => Some(id.clone()),
            _ => None,
        }
    }

    /// Build the charts for what the tab shows now if they are not, then fill them from the
    /// live window. Called whenever the page, the tab, the components or the values change.
    pub(super) fn monitoring_charts_sync(self: &Rc<Self>) {
        let Some(app_id) = self.monitoring_metrics_shown() else {
            self.monitoring_charts_drop();
            return;
        };
        let Some(ui) = self.ui.upgrade() else { return };
        let view = ui.global::<Monitoring>();
        let (names, index, component_id) = {
            let components = self.mon.components.borrow();
            let charted = charted(&components, &app_id);
            let Some(component) = shown(&charted, &self.mon.charts.picked.borrow()) else {
                drop(components);
                self.monitoring_charts_drop();
                return;
            };
            let names: Vec<SharedString> = charted
                .iter()
                .map(|component| plain(&component.name, NAME_CAP).into())
                .collect();
            let index = charted
                .iter()
                .position(|other| other.id == component.id)
                .unwrap_or(0);
            (names, index, component.id.clone())
        };
        view.set_metric_components(ModelRc::new(VecModel::from(names)));
        view.set_metric_component(index as i32);

        let stale = self
            .mon
            .charts
            .built
            .borrow()
            .as_ref()
            .is_none_or(|built| built.app_id != app_id || built.component_id != component_id);
        if stale {
            self.mon.charts.history.reset();
            let group =
                ChartGroup::new(Style::from_theme(&ui), ui.window().scale_factor(), now_ms());
            let [cpu, pids, disk] = specs();
            let built = Built {
                app_id,
                component_id,
                cpu: group.add(cpu),
                memory: group.add(memory_spec(None)),
                pids: group.add(pids),
                disk: group.add(disk),
                limit: None,
                group: group.clone(),
            };
            let app = Rc::downgrade(self);
            group.on_range_changed(move || {
                if let Some(app) = app.upgrade() {
                    app.monitoring_range_publish();
                    app.monitoring_history_sync();
                }
            });
            view.set_charts(group.model());
            *self.mon.charts.built.borrow_mut() = Some(built);
        }
        self.monitoring_history_applied();
        self.monitoring_clock_sync();
        self.monitoring_history_sync();
    }

    /// The component of the charts on screen and the stretch of time they hold samples for.
    pub(super) fn monitoring_charts_window(&self) -> Option<(String, (i64, i64))> {
        let built = self.mon.charts.built.borrow();
        let built = built.as_ref()?;
        Some((built.component_id.clone(), built.group.data_window()))
    }

    /// What is known of the host's history changed: draw the charts, the presets and the note
    /// again.
    pub(super) fn monitoring_history_applied(&self) {
        self.monitoring_charts_feed();
        self.monitoring_range_publish();
        if let Some(ui) = self.ui.upgrade() {
            let history = &self.mon.charts.history;
            let note = history::note(
                self.mon.interval_secs.get(),
                &history.reach(),
                &history.problem(),
            );
            ui.global::<Monitoring>().set_metrics_note(note.into());
        }
    }

    /// Give the charts what the live window holds for their component, after what the agent
    /// kept.
    fn monitoring_charts_feed(&self) {
        let live = self.mon.live.borrow();
        // The group tells the section when its range changes, so no borrow of the charts is
        // held while it is called.
        let (group, key, ids, new_limit) = {
            let mut built = self.mon.charts.built.borrow_mut();
            let Some(built) = built.as_mut() else { return };
            let limit = live
                .latest
                .get(&built.component_id)
                .and_then(|latest| latest.memory_limit);
            let changed = limit.is_some() && limit != built.limit;
            if changed {
                built.limit = limit;
            }
            (
                built.group.clone(),
                built.component_id.clone(),
                (built.cpu, built.memory, built.pids, built.disk),
                changed.then_some(limit),
            )
        };
        let (cpu, memory, pids, disk) = ids;
        if let Some(limit) = new_limit {
            group.set_spec(memory, memory_spec(limit));
        }
        let interval_ms = self.mon.interval_secs.get() as i64 * 1000;
        let rings = &live.rings;
        let history = &self.mon.charts.history;
        let one = |signal, label| lines(rings, &key, &[(signal, label)], interval_ms, history);
        group.set_series(cpu, one(Signal::Cpu, "CPU"));
        group.set_series(memory, one(Signal::Memory, "Memory"));
        group.set_series(pids, one(Signal::Pids, "Processes"));
        group.set_series(
            disk,
            lines(
                rings,
                &key,
                &[(Signal::DiskRead, "Read"), (Signal::DiskWrite, "Write")],
                interval_ms,
                history,
            ),
        );
        // A pan or a zoom stops where the data does.
        group.set_oldest(oldest_ms(
            &history.reach(),
            now_ms(),
            rings.oldest_ms([key.as_str()]),
        ));
    }

    /// The time-range control of the tab. Without history the presets beyond the live window
    /// are locked and say why.
    fn monitoring_range_publish(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let built = self.mon.charts.built.borrow();
        let Some(built) = built.as_ref() else { return };
        let (locked_above, reason) = preset_lock(&self.mon.charts.history.reach());
        ui.global::<Monitoring>().set_range(TimeRangeView {
            locked_above,
            locked_reason: reason.into(),
            ..built.group.range_view()
        });
    }

    /// The charts leave the screen: the group, its images and the clock go.
    pub(super) fn monitoring_charts_drop(&self) {
        self.mon.clock.stop();
        if self.mon.charts.built.borrow_mut().take().is_none() {
            return;
        }
        self.mon.charts.history.reset();
        if let Some(ui) = self.ui.upgrade() {
            let view = ui.global::<Monitoring>();
            view.set_charts(ModelRc::new(VecModel::<ChartView>::default()));
            view.set_metric_components(ModelRc::default());
        }
    }

    /// Run the section's one timer only while charts are on screen in a window that is not
    /// minimised. It moves the charts with the clock; it reads no host.
    pub(super) fn monitoring_clock_sync(self: &Rc<Self>) {
        let wanted = self.mon.visible.get() && self.mon.charts.built.borrow().is_some();
        if !wanted {
            self.mon.clock.stop();
        } else if !self.mon.clock.running() {
            let app = Rc::downgrade(self);
            self.mon.clock.start(
                slint::TimerMode::Repeated,
                std::time::Duration::from_secs(1),
                move || {
                    if let Some(app) = app.upgrade() {
                        app.monitoring_clock_tick();
                    }
                },
            );
        }
    }

    fn monitoring_clock_tick(self: &Rc<Self>) {
        let due = match (self.mon.charts.built.borrow().as_ref(), self.ui.upgrade()) {
            (Some(built), Some(ui)) => {
                built.group.set_scale(ui.window().scale_factor());
                built.group.tick(now_ms())
            }
            _ => false,
        };
        if due {
            self.monitoring_charts_feed();
            self.monitoring_history_sync();
        }
    }

    /// The charts of this component are the ones the tab shows when it next opens ("Jump to
    /// cause"); a component without charts leaves the pick as it is.
    pub(super) fn monitoring_metric_show(&self, component_id: &str) {
        *self.mon.charts.picked.borrow_mut() = component_id.to_string();
    }

    /// Another component's charts were asked for.
    pub(super) fn monitoring_metric_pick(self: &Rc<Self>, index: i32) {
        let Some(app_id) = self.monitoring_metrics_shown() else {
            return;
        };
        let picked = {
            let components = self.mon.components.borrow();
            let charted = charted(&components, &app_id);
            usize::try_from(index)
                .ok()
                .and_then(|index| charted.get(index).map(|component| component.id.clone()))
        };
        if let Some(picked) = picked {
            *self.mon.charts.picked.borrow_mut() = picked;
            self.monitoring_charts_sync();
        }
    }

    /// Auto refresh was switched (`on`) or another interval picked (`choice`); the other of
    /// the two stays as the control shows it.
    pub(super) fn monitoring_range_refresh(&self, on: Option<bool>, choice: Option<i32>) {
        self.monitoring_with_charts(|charts| {
            let now = charts.range_view();
            charts.set_refresh(
                on.unwrap_or(now.refresh_on),
                choice.unwrap_or(now.refresh_index),
            );
        });
    }

    /// Run `f` with the group of the charts on screen, when there is one: every tab with
    /// charts has its own group and range, and only one tab is shown at a time.
    pub(super) fn monitoring_with_charts(&self, f: impl FnOnce(&ChartGroup)) {
        // The group may call back into the section (its range changed), so no borrow is held.
        let group = match self.mon.tab.get() {
            // The history of a check is drawn on the Hub page as well as on the Uptime tab.
            _ if self.monitoring_uptime_group().is_some() => self.monitoring_uptime_group(),
            Tab::Logs => self.monitoring_logs_group(),
            Tab::Access => self.monitoring_access_group(),
            Tab::Deploys => self.monitoring_deploys_group(),
            _ => self
                .mon
                .charts
                .built
                .borrow()
                .as_ref()
                .map(|built| built.group.clone()),
        };
        if let Some(group) = group {
            f(&group);
        }
    }
}

#[cfg(test)]
mod tests;
