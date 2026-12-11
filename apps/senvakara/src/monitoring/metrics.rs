//! The Metrics tab of one app (MON-IMPL-21): the charts of one component at a time over the
//! live window, all under one time range.
//!
//! The charts show what the section's watch delivered since it opened (`ring`): nothing is
//! read for them, and nothing they show outlives the section. One [`ChartGroup`] owns their
//! range; it is built anew when another component or app is shown, since a group cannot drop
//! a chart. Four charts are on screen at once, well inside the group's budget.

use std::cell::RefCell;
use std::rc::Rc;

use senvakara_app::monitoring::ComponentRecord;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::{App, ChartView, Monitoring, RangeChoice, TimeRangeView};

use super::chart::{ChartGroup, ChartSpec, Series, Style, Unit};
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

/// The presets the live window can fill: nothing longer than what it holds.
pub(super) fn live_presets(presets: &[RangeChoice]) -> Vec<RangeChoice> {
    presets
        .iter()
        .filter(|choice| i64::from(choice.seconds) * 1000 <= LIVE_WINDOW_MS)
        .cloned()
        .collect()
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

/// The lines of one chart from the ring of `key`, with the usual time between two samples.
fn lines(rings: &Rings, key: &str, signals: &[(Signal, &str)], interval_ms: i64) -> Vec<Series> {
    signals
        .iter()
        .enumerate()
        .map(|(colour, (signal, label))| Series {
            interval_ms,
            ..rings.series(key, *signal, label, colour)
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
        view.set_metrics_note(note(self.mon.interval_secs.get()).into());

        let stale = self
            .mon
            .charts
            .built
            .borrow()
            .as_ref()
            .is_none_or(|built| built.app_id != app_id || built.component_id != component_id);
        if stale {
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
                }
            });
            view.set_charts(group.model());
            *self.mon.charts.built.borrow_mut() = Some(built);
        }
        self.monitoring_charts_feed();
        self.monitoring_range_publish();
        self.monitoring_clock_sync();
    }

    /// Give the charts what the live window holds for their component.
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
        let one = |signal, label| lines(rings, &key, &[(signal, label)], interval_ms);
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
            ),
        );
        // A pan or a zoom stops where the live window starts.
        group.set_oldest(rings.oldest_ms([key.as_str()]));
    }

    /// The time-range control of the tab, with only the presets the live window can fill.
    fn monitoring_range_publish(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let built = self.mon.charts.built.borrow();
        let Some(built) = built.as_ref() else { return };
        let range = built.group.range_view();
        let presets: Vec<RangeChoice> = live_presets(&range.presets.iter().collect::<Vec<_>>());
        ui.global::<Monitoring>().set_range(TimeRangeView {
            presets: ModelRc::new(VecModel::from(presets)),
            ..range
        });
    }

    /// The charts leave the screen: the group, its images and the clock go.
    pub(super) fn monitoring_charts_drop(&self) {
        self.mon.clock.stop();
        if self.mon.charts.built.borrow_mut().take().is_none() {
            return;
        }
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

    fn monitoring_clock_tick(&self) {
        let due = match (self.mon.charts.built.borrow().as_ref(), self.ui.upgrade()) {
            (Some(built), Some(ui)) => {
                built.group.set_scale(ui.window().scale_factor());
                built.group.tick(now_ms())
            }
            _ => false,
        };
        if due {
            self.monitoring_charts_feed();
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
mod tests {
    use super::*;

    fn component(id: &str, app: &str, kind: &str, host: Option<&str>) -> ComponentRecord {
        ComponentRecord {
            id: id.into(),
            app_id: app.into(),
            name: id.into(),
            kind: kind.into(),
            host_id: host.map(str::to_string),
            locator: id.into(),
            sources: Vec::new(),
            confirmed: true,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn all() -> Vec<ComponentRecord> {
        vec![
            component("web", "shop", "service.container", Some("h1")),
            component("site", "shop", "web_server_site", Some("h1")),
            component("db", "shop", "service.systemd", Some("h2")),
            component("api", "blog", "service.systemd", Some("h1")),
            component("pages", "shop", "provider_deployment", None),
        ]
    }

    #[test]
    fn only_the_apps_services_on_a_host_have_charts() {
        let components = all();
        let ids: Vec<&str> = charted(&components, "shop")
            .iter()
            .map(|component| component.id.as_str())
            .collect();
        assert_eq!(ids, ["web", "db"]);
    }

    #[test]
    fn the_first_component_is_shown_until_another_is_picked_and_again_when_it_is_gone() {
        let components = all();
        let charted = charted(&components, "shop");
        assert_eq!(shown(&charted, "").map(|c| c.id.as_str()), Some("web"));
        assert_eq!(shown(&charted, "db").map(|c| c.id.as_str()), Some("db"));
        assert_eq!(
            shown(&charted, "removed").map(|c| c.id.as_str()),
            Some("web")
        );
        assert!(shown(&[], "db").is_none());
    }

    #[test]
    fn the_memory_limit_is_the_threshold_line_of_the_memory_chart() {
        assert_eq!(memory_spec(None).threshold, None);
        assert_eq!(
            memory_spec(Some(536_870_912)).threshold,
            Some(536_870_912.0)
        );
        assert_eq!(memory_spec(None).unit, Unit::Bytes);
    }

    #[test]
    fn every_chart_says_why_it_is_empty_and_what_history_needs() {
        let mut all = specs().to_vec();
        all.push(memory_spec(None));
        assert_eq!(all.len(), 4);
        for spec in all {
            assert!(
                spec.empty.ends_with("History needs the agent."),
                "{}",
                spec.title
            );
        }
    }

    #[test]
    fn the_presets_stop_at_what_the_live_window_holds() {
        let presets: Vec<RangeChoice> = super::super::chart::PRESETS
            .iter()
            .map(|(seconds, label)| RangeChoice {
                seconds: *seconds as i32,
                label: (*label).into(),
            })
            .collect();
        let labels: Vec<String> = live_presets(&presets)
            .iter()
            .map(|choice| choice.label.to_string())
            .collect();
        assert_eq!(labels, ["5 min", "15 min", "1 h"]);
    }

    #[test]
    fn the_note_states_the_window_the_interval_and_what_history_needs() {
        assert_eq!(
            note(5),
            "These charts hold the last 60 minutes, read every 5 s while Monitoring is open, \
             and are forgotten when you leave. History needs the agent."
        );
        assert!(note(0).starts_with("These charts hold the last 60 minutes while"));
    }

    #[test]
    fn a_chart_line_carries_the_read_interval_so_a_missed_read_is_a_gap() {
        use senvakara_app::monitoring::{ComponentUse, UseState};
        let mut rings = Rings::default();
        let latest = ComponentUse {
            component_id: "web".into(),
            host_id: "h1".into(),
            state: UseState::Measured,
            reason: None,
            cpu_percent: Some(3.0),
            memory_bytes: None,
            memory_limit: None,
            pids: None,
            read_bytes_per_sec: Some(10.0),
            write_bytes_per_sec: Some(20.0),
            approximate: false,
        };
        rings.push("web", super::super::ring::Sample::of(1_000, &latest));
        let disk = lines(
            &rings,
            "web",
            &[(Signal::DiskRead, "Read"), (Signal::DiskWrite, "Write")],
            5_000,
        );
        assert_eq!(disk.len(), 2);
        assert_eq!((disk[0].label.as_str(), disk[0].colour), ("Read", 0));
        assert_eq!((disk[1].label.as_str(), disk[1].colour), ("Write", 1));
        assert_eq!(disk[1].points, [(1_000, 20.0)]);
        assert_eq!(disk[0].interval_ms, 5_000);
    }
}
