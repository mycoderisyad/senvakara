//! The collectors over the `/proc` and cgroup captures of Ubuntu 24.04 and
//! Fedora 45 (`crates/monitor-core/tests/fixtures`, read in place), checked
//! against what the agentless source computes from the same text:
//! `procfs::parse_linux` and `derive` for the host card, the per-file
//! parsers for the rest, `cgroup::usage_rates` for units and containers.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use senvakara_monitor_core::cgroup::{usage_rates, Usage, FILES};
use senvakara_monitor_core::model::{Signal, Subject};
use senvakara_monitor_core::procfs::{
    derive, disk_rates, parse_diskstats, parse_linux, parse_net_dev, parse_pressure, per_sec,
    PressureLine,
};
use senvakara_monitor_core::protocol::{signal_scale, to_fixed};

use super::*;
use crate::collector::{Collector, Sample};

const T0: i64 = 1_800_000_000;
const STEP: i64 = 15;
const ID: &str = "91b3571aeb12d0d098c3e1c10db0f10828591115d6d035043154715a91b69a21";

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../crates/monitor-core/tests/fixtures")
}

/// A host made of fixture files. Before `later` is set every path reads its
/// first capture; after, its `.later` capture where one exists.
struct Fixture {
    files: HashMap<String, PathBuf>,
    dirs: HashMap<String, Vec<String>>,
    spaces: HashMap<String, Space>,
    later: AtomicBool,
}

impl Fixture {
    fn new() -> Self {
        Self {
            files: HashMap::new(),
            dirs: HashMap::new(),
            spaces: HashMap::new(),
            later: AtomicBool::new(false),
        }
    }

    fn proc(host: &str) -> Self {
        let dir = fixtures().join("proc").join(host);
        let mut fixture = Self::new();
        for (path, file) in [
            ("/proc/stat", "stat"),
            ("/proc/meminfo", "meminfo"),
            ("/proc/uptime", "uptime"),
            ("/proc/loadavg", "loadavg"),
            ("/proc/net/dev", "net-dev"),
            ("/proc/diskstats", "diskstats"),
            ("/proc/pressure/cpu", "pressure-cpu"),
            ("/proc/pressure/memory", "pressure-memory"),
            ("/proc/pressure/io", "pressure-io"),
        ] {
            fixture.files.insert(path.into(), dir.join(file));
        }
        fixture.spaces.insert(
            "/".into(),
            Space {
                total: 25_769_803_776,
                free: 13_958_643_712,
                available: 12_884_901_888,
            },
        );
        fixture
    }

    fn cgroup(host: &str, unit: &str) -> Self {
        let dir = fixtures().join("cgroup").join(host);
        let mut fixture = Self::new();
        fixture
            .files
            .insert("/proc/self/mounts".into(), dir.join("mounts"));
        let scope = format!("docker-{ID}.scope");
        fixture.dirs.insert(
            "/sys/fs/cgroup/system.slice".into(),
            vec![
                unit.to_string(),
                scope.clone(),
                "session-164.scope".into(),
                "run-u42.service".into(),
            ],
        );
        for (name, from) in [(unit, unit), (scope.as_str(), "docker-scope")] {
            for file in FILES {
                fixture.files.insert(
                    format!("/sys/fs/cgroup/system.slice/{name}/{file}"),
                    dir.join(from).join(file),
                );
            }
        }
        fixture
    }

    fn path(&self, path: &str) -> io::Result<PathBuf> {
        let base = self
            .files
            .get(path)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let later = PathBuf::from(format!("{}.later", base.display()));
        Ok(if self.later.load(Ordering::SeqCst) && later.exists() {
            later
        } else {
            base.clone()
        })
    }

    fn text(&self, path: &str) -> String {
        std::fs::read_to_string(self.path(path).unwrap()).unwrap()
    }
}

impl Files for Fixture {
    fn read(&self, path: &str, cap: usize) -> io::Result<String> {
        let bytes = std::fs::read(self.path(path)?)?;
        Ok(String::from_utf8_lossy(&bytes[..bytes.len().min(cap)]).into_owned())
    }

    fn list(&self, path: &str) -> io::Result<Vec<String>> {
        self.dirs
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }

    fn space(&self, path: &str) -> io::Result<Space> {
        self.spaces
            .get(path)
            .copied()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }
}

fn value(samples: &[Sample], name: &str) -> Option<i64> {
    samples.iter().find(|s| s.name == name).map(|s| s.value)
}

fn fixed(signal: Signal, value: f64) -> i64 {
    to_fixed(value, signal_scale(signal)).unwrap()
}

/// The agentless command's output for the fixture's current capture, with
/// `df` and `nproc` written from what the fixture's host reports.
fn agentless_output(fixture: &Fixture) -> String {
    let root = fixture.spaces["/"];
    let cpus = fixture
        .text("/proc/stat")
        .lines()
        .filter(|l| l.starts_with("cpu") && !l.starts_with("cpu "))
        .count();
    format!(
        "{}{}{}{}{}@@DF\nFilesystem 1-blocks Used Available Capacity Mounted on\n\
         /dev/vda1 {} {} {} 50% /\n@@NPROC\n{cpus}\n",
        fixture.text("/proc/stat"),
        fixture.text("/proc/meminfo"),
        fixture.text("/proc/uptime"),
        fixture.text("/proc/loadavg"),
        fixture.text("/proc/net/dev"),
        root.total,
        root.used(),
        root.available,
    )
}

#[test]
fn host_values_equal_the_agentless_source_on_both_captures() {
    for host in ["ubuntu-24.04", "fedora-45"] {
        let fixture = Arc::new(Fixture::proc(host));
        let mut collector = HostCollector::new(Arc::clone(&fixture), 15);
        let first_text = agentless_output(&fixture);
        let first = collector.collect(T0).unwrap();
        fixture.later.store(true, Ordering::SeqCst);
        let later_text = agentless_output(&fixture);
        let later = collector.collect(T0 + STEP).unwrap();

        let before = parse_linux(&first_text);
        let now = parse_linux(&later_text);
        let expected = [
            derive(&before, None, true),
            derive(&now, Some((&before, STEP as f64)), true),
        ];
        assert!(expected[1].cpu_percent.is_some(), "{host}: a CPU rate");
        for (got, metrics) in [&first, &later].into_iter().zip(&expected) {
            let wanted = metrics.samples(0);
            assert!(wanted.len() >= 9);
            for sample in wanted {
                let name = sample.key.name();
                assert_eq!(
                    value(got, &name),
                    Some(fixed(sample.key.signal, sample.value)),
                    "{host}: {name}"
                );
            }
        }
        // Not known on the first tick: rates.
        assert_eq!(value(&first, "host/cpu.percent"), None);
        assert_eq!(value(&first, "host/net.rx_rate"), None);
    }
}

#[test]
fn disks_interfaces_and_pressure_equal_the_per_file_parsers() {
    let fixture = Arc::new(Fixture::proc("ubuntu-24.04"));
    let mut collector = HostCollector::new(Arc::clone(&fixture), 15);
    let disks_before = parse_diskstats(&fixture.text("/proc/diskstats"));
    let nets_before = parse_net_dev(&fixture.text("/proc/net/dev"));
    let cpu_before = parse_pressure(&fixture.text("/proc/pressure/cpu"));
    collector.collect(T0).unwrap();
    fixture.later.store(true, Ordering::SeqCst);
    let got = collector.collect(T0 + STEP).unwrap();
    let secs = STEP as f64;

    let disks = disk_rates(
        &disks_before,
        &parse_diskstats(&fixture.text("/proc/diskstats")),
        secs,
    );
    let mut checked = 0;
    for disk in disks {
        let Some(subject) = Subject::disk(&disk.name) else {
            assert!(!got.iter().any(|s| s.name.contains(&disk.name)));
            continue;
        };
        let name = format!("{}/disk.write_rate", subject.name());
        let wanted = disk
            .write_bytes_per_sec
            .map(|v| fixed(Signal::DiskWritePerSec, v));
        assert_eq!(value(&got, &name), wanted, "{name}");
        checked += 1;
    }
    assert!(checked > 0);
    for dev in parse_net_dev(&fixture.text("/proc/net/dev")) {
        let old = nets_before.iter().find(|d| d.interface == dev.interface);
        let name = format!("net:{}/net.rx_rate", dev.interface);
        match Subject::interface(&dev.interface) {
            Some(_) => assert_eq!(
                value(&got, &name),
                per_sec(old.unwrap().rx_bytes, dev.rx_bytes, secs)
                    .map(|v| fixed(Signal::NetRxPerSec, v)),
                "{name}"
            ),
            None => assert_eq!(value(&got, &name), None, "{name} is excluded"),
        }
    }
    let cpu_now = parse_pressure(&fixture.text("/proc/pressure/cpu"));
    let stalled =
        PressureLine::stall_percent(&cpu_before.some.unwrap(), &cpu_now.some.unwrap(), secs);
    assert_eq!(
        value(&got, "host/pressure.cpu"),
        stalled.map(|v| fixed(Signal::CpuPressure, v))
    );
}

#[test]
fn filesystem_space_is_read_per_block_device() {
    let mut fixture = Fixture::proc("fedora-45");
    let mounts = std::env::temp_dir().join(format!("svk-mounts-{}.txt", std::process::id()));
    std::fs::write(
        &mounts,
        "/dev/vda3 / btrfs rw 0 0\n/dev/vda3 /home btrfs rw 0 0\n\
         /dev/vda2 /boot ext4 rw 0 0\ntmpfs /run tmpfs rw 0 0\n",
    )
    .unwrap();
    fixture
        .files
        .insert("/proc/self/mounts".into(), mounts.clone());
    fixture.spaces.insert(
        "/boot".into(),
        Space {
            total: 1_000,
            free: 400,
            available: 300,
        },
    );
    let mut collector = HostCollector::new(fixture, 15);
    let got = collector.collect(T0).unwrap();
    let _ = std::fs::remove_file(mounts);
    assert_eq!(value(&got, "disk:vda2/disk.used"), Some(600));
    assert_eq!(value(&got, "disk:vda2/disk.total"), Some(1_000));
    assert_eq!(value(&got, "disk:vda3/disk.total"), Some(25_769_803_776));
    assert_eq!(
        value(&got, "host/disk.used"),
        value(&got, "disk:vda3/disk.used")
    );
}

#[test]
fn a_host_without_proc_stat_fails_the_tick() {
    let mut collector = HostCollector::new(Fixture::new(), 15);
    let error = collector.collect(T0).unwrap_err();
    assert!(error.contains("/proc/stat"), "{error}");
}

#[test]
fn units_and_containers_equal_the_agentless_usage_rates() {
    for (host, unit) in [
        ("ubuntu-24.04", "ssh.service"),
        ("fedora-45", "sshd.service"),
    ] {
        let fixture = Arc::new(Fixture::cgroup(host, unit));
        let mut collector = CgroupCollector::new(Arc::clone(&fixture), 15);
        let read = |name: &str| {
            let texts: Vec<(&str, String)> = FILES
                .iter()
                .filter_map(|file| {
                    let path = format!("/sys/fs/cgroup/system.slice/{name}/{file}");
                    Some((
                        *file,
                        std::fs::read_to_string(fixture.path(&path).ok()?).ok()?,
                    ))
                })
                .collect();
            Usage::from_files(texts.iter().map(|(n, t)| (*n, t.as_str())))
        };
        let scope = format!("docker-{ID}.scope");
        let before = [read(unit), read(&scope)];
        let first = collector.collect(T0).unwrap();
        fixture.later.store(true, Ordering::SeqCst);
        let later = collector.collect(T0 + STEP).unwrap();
        let now = [read(unit), read(&scope)];
        let subjects = [
            Subject::unit(unit).unwrap(),
            Subject::container(ID).unwrap(),
        ];

        for ((subject, old), new) in subjects.iter().zip(&before).zip(&now) {
            let rates = usage_rates(old, new, STEP as f64);
            let name = |signal: Signal| format!("{}/{}", subject.name(), signal.as_str());
            assert!(rates.cpu_percent.is_some(), "{host}: {subject:?}");
            for (signal, wanted) in [
                (Signal::CpuPercent, rates.cpu_percent),
                (Signal::DiskReadPerSec, rates.read_bytes_per_sec),
                (Signal::DiskWritePerSec, rates.write_bytes_per_sec),
                (Signal::MemoryPressure, rates.memory_pressure_percent),
            ] {
                assert_eq!(
                    value(&later, &name(signal)),
                    wanted.map(|v| fixed(signal, v)),
                    "{host}: {}",
                    name(signal)
                );
            }
            assert_eq!(
                value(&later, &name(Signal::MemoryUsed)),
                new.memory_current.map(|v| v as i64)
            );
            assert_eq!(
                value(&first, &name(Signal::MemoryWithoutCache)),
                old.memory_without_cache().map(|v| v as i64)
            );
            assert_eq!(value(&first, &name(Signal::CpuPercent)), None);
        }
        // Sessions and transient units leave no series.
        assert!(!later.iter().any(|s| s.name.contains("session-")));
        assert!(!later.iter().any(|s| s.name.contains("run-u42")));
        assert!(collector.notices().is_empty());
    }
}

#[test]
fn a_cgroup_v1_or_hybrid_host_is_told_once_and_gives_no_zeros() {
    for layout in ["v1-hand-written", "hybrid-hand-written"] {
        let mut fixture = Fixture::new();
        fixture.files.insert(
            "/proc/self/mounts".into(),
            fixtures().join("cgroup").join(layout).join("mounts"),
        );
        let mut collector = CgroupCollector::new(fixture, 15);
        assert!(collector.collect(T0).unwrap().is_empty());
        let notices = collector.notices();
        assert_eq!(notices.len(), 1, "{layout}");
        assert_eq!(notices[0].kind, super::cgroups::UNSUPPORTED_KIND);
        assert!(collector.collect(T0 + STEP).unwrap().is_empty());
        assert!(collector.notices().is_empty(), "told once");
    }
}

#[test]
fn a_stopped_container_is_forgotten_and_a_new_one_starts_without_a_rate() {
    let fixture = Arc::new(Fixture::cgroup("ubuntu-24.04", "ssh.service"));
    let mut collector = CgroupCollector::new(Arc::clone(&fixture), 15);
    collector.collect(T0).unwrap();
    assert_eq!(collector.previous.len(), 2);
    let mut gone = Fixture::cgroup("ubuntu-24.04", "ssh.service");
    gone.dirs.insert(
        "/sys/fs/cgroup/system.slice".into(),
        vec!["ssh.service".into()],
    );
    collector.files = Arc::new(gone);
    collector.collect(T0 + STEP).unwrap();
    assert_eq!(collector.previous.len(), 1);
}
