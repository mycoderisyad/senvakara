//! Units and containers from the cgroup v2 tree (`MONITORING.md` §4.3).

use std::collections::HashMap;

use senvakara_monitor_core::cgroup::{
    classify, detect, usage_rates, CgroupKind, CgroupVersion, Usage, FILES,
};
use senvakara_monitor_core::model::{Signal, Subject};
use serde_json::json;

use super::{push_all, Files, CGROUP_FILE_CAP, PROC_FILE_CAP};
use crate::collector::{Collector, Notice, Sample};

/// Where the cgroup v2 hierarchy is mounted.
pub const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// The parents of the cgroups read: systemd's services and Docker scopes
/// (systemd driver, observed), and Docker's own tree (cgroupfs driver,
/// documented only).
const PARENTS: [&str; 2] = ["system.slice", "docker"];

/// Most cgroups read per tick; the rest wait for the series cap anyway.
pub(super) const MAX_CGROUPS: usize = 500;

/// Kind of the event a host with another cgroup layout gets, once.
pub const UNSUPPORTED_KIND: &str = "collector.unsupported";

/// Reads every unit and container each tick. Memory: one [`Usage`] (about
/// 300 bytes) per cgroup seen in the last tick, at most [`MAX_CGROUPS`].
pub struct CgroupCollector<F: Files> {
    pub(super) files: F,
    interval_secs: u32,
    layout: Option<CgroupVersion>,
    pub(super) previous: HashMap<String, (i64, Usage)>,
    notices: Vec<Notice>,
}

impl<F: Files> CgroupCollector<F> {
    pub fn new(files: F, interval_secs: u32) -> Self {
        Self {
            files,
            interval_secs,
            layout: None,
            previous: HashMap::new(),
            notices: Vec::new(),
        }
    }

    /// The layout, read once from the mount table. A host that is not on
    /// the unified v2 hierarchy is told once as an event and then read no
    /// more.
    fn layout(&mut self) -> CgroupVersion {
        if let Some(layout) = self.layout {
            return layout;
        }
        let mounts = self
            .files
            .read("/proc/self/mounts", PROC_FILE_CAP)
            .unwrap_or_default();
        let layout = detect(&mounts);
        if !layout.is_supported() {
            let name = match layout {
                CgroupVersion::V1 => "cgroup v1",
                CgroupVersion::Hybrid => "the hybrid cgroup layout",
                _ => "no cgroup mount found",
            };
            self.notices.push(Notice {
                key: "cgroup-layout".into(),
                kind: UNSUPPORTED_KIND.into(),
                body: json!({
                    "collector": "cgroups",
                    "layout": layout,
                    "message": format!(
                        "This host uses {name}. Per-app CPU, memory and I/O need cgroup v2 \
                         and are not shown; host metrics are."
                    ),
                }),
            });
        }
        self.layout = Some(layout);
        layout
    }

    /// The cgroup paths to read, relative to [`CGROUP_ROOT`], with their
    /// subjects. Sessions and transient units have none and are skipped.
    fn cgroups(&self) -> Vec<(String, Subject)> {
        let mut out = Vec::new();
        for parent in PARENTS {
            let Ok(names) = self.files.list(&format!("{CGROUP_ROOT}/{parent}")) else {
                continue;
            };
            for name in names {
                let path = format!("{parent}/{name}");
                let kind = classify(&path);
                if !matches!(
                    kind,
                    CgroupKind::Service { .. } | CgroupKind::Container { .. }
                ) {
                    continue;
                }
                if let Some(subject) = kind.subject() {
                    if out.len() < MAX_CGROUPS {
                        out.push((path, subject));
                    }
                }
            }
        }
        out
    }

    fn usage(&self, path: &str) -> Usage {
        let texts: Vec<(&str, String)> = FILES
            .iter()
            .filter_map(|file| {
                let text = self
                    .files
                    .read(&format!("{CGROUP_ROOT}/{path}/{file}"), CGROUP_FILE_CAP)
                    .ok()?;
                Some((*file, text))
            })
            .collect();
        Usage::from_files(texts.iter().map(|(name, text)| (*name, text.as_str())))
    }
}

/// The series of one cgroup at one tick; rates need the previous reading.
pub(super) fn usage_samples(
    subject: &Subject,
    now: &Usage,
    previous: Option<(&Usage, f64)>,
) -> Vec<Sample> {
    let mut out = Vec::new();
    let as_f64 = |value: Option<u64>| value.map(|v| v as f64);
    push_all(
        &mut out,
        subject,
        &[
            (Signal::MemoryUsed, as_f64(now.memory_current)),
            (
                Signal::MemoryWithoutCache,
                as_f64(now.memory_without_cache()),
            ),
            (
                Signal::MemoryLimit,
                as_f64(now.memory_max.and_then(|max| max.bytes())),
            ),
            (Signal::Pids, as_f64(now.pids)),
            (
                Signal::MemoryMaxEvents,
                as_f64(now.memory_events.map(|e| e.max)),
            ),
            (
                Signal::OomKills,
                as_f64(now.memory_events.map(|e| e.oom_kill)),
            ),
        ],
    );
    if let Some((before, secs)) = previous {
        let rates = usage_rates(before, now, secs);
        push_all(
            &mut out,
            subject,
            &[
                (Signal::CpuPercent, rates.cpu_percent),
                (Signal::DiskReadPerSec, rates.read_bytes_per_sec),
                (Signal::DiskWritePerSec, rates.write_bytes_per_sec),
                (Signal::CpuPressure, rates.cpu_pressure_percent),
                (Signal::MemoryPressure, rates.memory_pressure_percent),
                (Signal::IoPressure, rates.io_pressure_percent),
            ],
        );
    }
    out
}

impl<F: Files> Collector for CgroupCollector<F> {
    fn name(&self) -> &str {
        "cgroups"
    }

    fn interval_secs(&self) -> u32 {
        self.interval_secs
    }

    fn collect(&mut self, now: i64) -> Result<Vec<Sample>, String> {
        if !self.layout().is_supported() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut seen = HashMap::new();
        for (path, subject) in self.cgroups() {
            let usage = self.usage(&path);
            let previous = self
                .previous
                .get(&path)
                .filter(|(ts, _)| *ts < now)
                .map(|(ts, before)| (before, (now - ts) as f64));
            out.extend(usage_samples(&subject, &usage, previous));
            seen.insert(path, (now, usage));
        }
        // A cgroup gone since the last tick is forgotten, so a stopped
        // container leaves nothing behind.
        self.previous = seen;
        Ok(out)
    }

    fn notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }
}
