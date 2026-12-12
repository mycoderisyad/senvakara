//! The Hosts page: every SSH host with its own metrics, the state of its read, its agent
//! (`agent`) and its components grouped by app.

use senvakara_app::monitoring::{ComponentRecord, HostSummary};
use senvakara_app::Metrics;
use slint::{ModelRc, VecModel};

use crate::{App, Meter, MonHost, MonHostApp, MonHostLine};

use super::overview::{line, Line};
use super::status::{HostNote, Reading, Status};
use super::wording::{bytes, plain, sentence, NAME_CAP};

/// The state of a host's read, in a word with its shape, and the sentence that goes with it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct HostState {
    pub(super) status: Status,
    /// "Read" | "Skipped" | "Failed" | "Waiting"
    pub(super) word: &'static str,
    /// Why the host is not read and what to do; empty when it is read.
    pub(super) note: String,
}

/// The state of a host from its metrics, the note of its last read and what the backend
/// says when there is neither.
pub(super) fn host_state(
    metrics: Option<&Metrics>,
    note: Option<&HostNote>,
    said: Option<&str>,
) -> HostState {
    match (note, metrics) {
        (
            Some(HostNote::Failed {
                reason,
                retry_in_secs,
            }),
            _,
        ) => HostState {
            status: Status::Problem,
            word: "Failed",
            note: format!("{} Trying again in {retry_in_secs} s.", sentence(reason)),
        },
        (Some(HostNote::Skipped(reason)), _) => HostState {
            status: Status::Unknown,
            word: "Skipped",
            note: sentence(reason),
        },
        (None, Some(_)) => HostState {
            status: Status::Fine,
            word: "Read",
            note: String::new(),
        },
        (None, None) => HostState {
            status: Status::Unknown,
            word: "Waiting",
            note: said.map_or_else(|| "No reading yet.".to_string(), sentence),
        },
    }
}

fn uptime(secs: f64) -> String {
    let minutes = (secs.max(0.0) / 60.0) as u64;
    let (days, hours, minutes) = (minutes / 1440, minutes % 1440 / 60, minutes % 60);
    if days > 0 {
        format!("{days}d {hours}h")
    } else {
        format!("{hours}h {minutes}m")
    }
}

/// The meters of a host (label, value, filled part) and the line of facts under them.
pub(super) fn meters(metrics: &Metrics) -> (Vec<(String, String, f32)>, String) {
    let fraction = |used: u64, total: u64| {
        if total == 0 {
            0.0
        } else {
            (used as f32 / total as f32).clamp(0.0, 1.0)
        }
    };
    let of = |used: u64, total: u64| format!("{} of {}", bytes(used), bytes(total));
    let list = vec![
        (
            format!("CPU ({} cores)", metrics.cpu_count),
            metrics
                .cpu_percent
                .map_or_else(|| "measuring".to_string(), |cpu| format!("{cpu:.0} %")),
            (metrics.cpu_percent.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0) as f32,
        ),
        (
            "Memory".to_string(),
            of(metrics.mem_used, metrics.mem_total),
            fraction(metrics.mem_used, metrics.mem_total),
        ),
        (
            "System disk".to_string(),
            of(metrics.disk_used, metrics.disk_total),
            fraction(metrics.disk_used, metrics.disk_total),
        ),
    ];
    let mut facts = Vec::new();
    if let Some(load) = metrics.load1 {
        facts.push(format!("Load {load:.2}"));
    }
    facts.push(format!("Up {}", uptime(metrics.uptime_secs)));
    if metrics.swap_used > 0 {
        facts.push(format!("Swap {}", bytes(metrics.swap_used)));
    }
    (list, facts.join("  ·  "))
}

/// What a component says in the Hosts page: its numbers, or why it has none.
pub(super) fn detail(line: &Line) -> String {
    if line.reading != Reading::Running {
        return line.note.clone();
    }
    let mut parts = Vec::new();
    if line.cpu.value.is_some() {
        parts.push(format!("CPU {}", line.cpu.text));
    }
    if line.memory.value.is_some() {
        parts.push(format!("memory {}", line.memory.text));
    }
    if parts.is_empty() {
        return "The host reported no CPU or memory for it.".to_string();
    }
    let mut text = parts.join(", ");
    if line.approximate {
        text.push_str(" (approximate)");
    }
    text
}

fn line_view(line: &Line) -> MonHostLine {
    MonHostLine {
        name: line.name.as_str().into(),
        kind: line.kind.into(),
        detail: detail(line).into(),
        tone: line.reading.tone().into(),
        status: line.reading.word().into(),
    }
}

impl App {
    /// One host of the page: its state, its meters and its components by app.
    fn monitoring_host_view(&self, host: &HostSummary, components: &[ComponentRecord]) -> MonHost {
        let live = self.mon.live.borrow();
        let note = live.notes.get(&host.host_id);
        let metrics = live.metrics.get(&host.host_id).or(host.metrics.as_ref());
        let state = host_state(metrics, note, host.reason.as_deref());
        let shown = metrics.filter(|_| note.is_none()).map(meters);
        let (meter_list, facts) = shown.unwrap_or_default();
        let apps: Vec<MonHostApp> = host
            .apps
            .iter()
            .map(|app| {
                let lines: Vec<MonHostLine> = components
                    .iter()
                    .filter(|component| {
                        component.app_id == app.id
                            && component.host_id.as_deref() == Some(host.host_id.as_str())
                    })
                    .map(|component| {
                        line_view(&line(
                            component,
                            Some(&host.name),
                            live.latest.get(&component.id),
                            note,
                        ))
                    })
                    .collect();
                MonHostApp {
                    id: app.id.as_str().into(),
                    name: plain(&app.name, NAME_CAP).into(),
                    lines: ModelRc::new(VecModel::from(lines)),
                }
            })
            .collect();
        let meter_list: Vec<Meter> = meter_list
            .into_iter()
            .map(|(label, value, fraction)| Meter {
                label: label.into(),
                value: value.into(),
                fraction,
            })
            .collect();
        MonHost {
            id: host.host_id.as_str().into(),
            name: plain(&host.name, NAME_CAP).into(),
            tone: state.status.tone().into(),
            status: state.word.into(),
            note: state.note.into(),
            meters: ModelRc::new(VecModel::from(meter_list)),
            facts: facts.into(),
            apps: ModelRc::new(VecModel::from(apps)),
            agent: self.monitoring_agent_view(&host.host_id),
        }
    }

    /// Fill the Hosts page.
    pub(super) fn monitoring_publish_hosts(&self) {
        let components = self.mon.components.borrow();
        let hosts: Vec<MonHost> = self
            .mon
            .hosts
            .borrow()
            .iter()
            .map(|host| self.monitoring_host_view(host, &components))
            .collect();
        super::sync_rows(&self.mon.host_model, hosts);
    }
}

#[cfg(test)]
mod tests {
    use super::super::table::Cell;
    use super::*;

    fn metrics() -> Metrics {
        Metrics {
            cpu_percent: Some(41.6),
            cpu_count: 4,
            mem_used: 2 * 1_073_741_824,
            mem_total: 8 * 1_073_741_824,
            swap_used: 0,
            swap_total: 0,
            disk_used: 30 * 1_073_741_824,
            disk_total: 40 * 1_073_741_824,
            net_rx_per_sec: None,
            net_tx_per_sec: None,
            uptime_secs: 3.0 * 86_400.0 + 2.0 * 3_600.0,
            load1: Some(0.42),
        }
    }

    fn running(cpu: Option<f64>) -> Line {
        Line {
            id: "c1".into(),
            name: "nginx".into(),
            kind: "systemd service",
            host: "web-01".into(),
            reading: Reading::Running,
            cpu: cpu.map_or_else(
                || Cell::missing("x"),
                |cpu| Cell::of(cpu, format!("{cpu:.1} %")),
            ),
            memory: Cell::of(1.0, "1.5 GiB".into()),
            pids: Cell::missing("x"),
            restarts: Cell::missing("x"),
            approximate: false,
            note: String::new(),
        }
    }

    #[test]
    fn a_host_that_was_read_is_fine_and_needs_no_note() {
        let state = host_state(Some(&metrics()), None, Some("No reading yet"));
        assert_eq!((state.status, state.word), (Status::Fine, "Read"));
        assert_eq!(state.note, "");
    }

    #[test]
    fn a_skipped_host_gives_the_backends_reason_even_with_older_metrics() {
        let note = HostNote::Skipped("Connect once and trust the host key".into());
        let state = host_state(Some(&metrics()), Some(&note), None);
        assert_eq!((state.status, state.word), (Status::Unknown, "Skipped"));
        assert_eq!(state.note, "Connect once and trust the host key.");
    }

    #[test]
    fn a_failed_host_is_a_problem_and_says_when_it_is_tried_again() {
        let note = HostNote::Failed {
            reason: "The host did not answer in time".into(),
            retry_in_secs: 40,
        };
        let state = host_state(None, Some(&note), None);
        assert_eq!((state.status, state.word), (Status::Problem, "Failed"));
        assert_eq!(
            state.note,
            "The host did not answer in time. Trying again in 40 s."
        );
    }

    #[test]
    fn a_host_without_a_read_waits_and_says_what_the_backend_said() {
        let state = host_state(None, None, Some("No reading yet"));
        assert_eq!((state.status, state.word), (Status::Unknown, "Waiting"));
        assert_eq!(state.note, "No reading yet.");
        assert_eq!(host_state(None, None, None).note, "No reading yet.");
    }

    #[test]
    fn the_meters_show_cpu_memory_and_disk_with_their_filled_part() {
        let (list, facts) = meters(&metrics());
        assert_eq!(list[0].0, "CPU (4 cores)");
        assert_eq!(list[0].1, "42 %");
        assert_eq!(list[1].1, "2 GiB of 8 GiB");
        assert!((list[1].2 - 0.25).abs() < 1e-6);
        assert!((list[2].2 - 0.75).abs() < 1e-6);
        assert_eq!(facts, "Load 0.42  ·  Up 3d 2h");
    }

    #[test]
    fn a_host_still_measuring_its_cpu_says_so_and_fills_nothing() {
        let first = Metrics {
            cpu_percent: None,
            mem_total: 0,
            ..metrics()
        };
        let (list, _) = meters(&first);
        assert_eq!(list[0].1, "measuring");
        assert_eq!(list[0].2, 0.0);
        assert_eq!(
            list[1].2, 0.0,
            "no total: nothing to fill, and no division by zero"
        );
    }

    #[test]
    fn a_running_component_shows_its_numbers_and_another_its_reason() {
        assert_eq!(detail(&running(Some(12.0))), "CPU 12.0 %, memory 1.5 GiB");
        assert_eq!(detail(&running(None)), "memory 1.5 GiB");
        let gone = Line {
            reading: Reading::Gone,
            note: "The container was recreated: scan the host again.".into(),
            ..running(Some(1.0))
        };
        assert_eq!(
            detail(&gone),
            "The container was recreated: scan the host again."
        );
    }
}
