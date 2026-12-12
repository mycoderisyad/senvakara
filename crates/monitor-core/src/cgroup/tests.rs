//! The cgroup parsers against files captured on real hosts (a unit and a
//! Docker container on Ubuntu 24.04 and Fedora 45, read with `cat` five
//! seconds apart: the `.later` files), against layouts written by hand from
//! the kernel and systemd documentation (`v1-hand-written`,
//! `hybrid-hand-written`), and against cut and hostile text.

use super::*;

/// The ten files of one cgroup directory and the counters read again.
struct Group {
    files: [(&'static str, &'static str); 10],
    later: [(&'static str, &'static str); 3],
}

macro_rules! group {
    ($dir:literal) => {
        Group {
            files: [
                (
                    "cpu.stat",
                    include_str!(concat!("../../tests/fixtures/cgroup/", $dir, "/cpu.stat")),
                ),
                (
                    "memory.current",
                    include_str!(concat!(
                        "../../tests/fixtures/cgroup/",
                        $dir,
                        "/memory.current"
                    )),
                ),
                (
                    "memory.max",
                    include_str!(concat!("../../tests/fixtures/cgroup/", $dir, "/memory.max")),
                ),
                (
                    "memory.stat",
                    include_str!(concat!(
                        "../../tests/fixtures/cgroup/",
                        $dir,
                        "/memory.stat"
                    )),
                ),
                (
                    "memory.events",
                    include_str!(concat!(
                        "../../tests/fixtures/cgroup/",
                        $dir,
                        "/memory.events"
                    )),
                ),
                (
                    "io.stat",
                    include_str!(concat!("../../tests/fixtures/cgroup/", $dir, "/io.stat")),
                ),
                (
                    "pids.current",
                    include_str!(concat!(
                        "../../tests/fixtures/cgroup/",
                        $dir,
                        "/pids.current"
                    )),
                ),
                (
                    "cpu.pressure",
                    include_str!(concat!(
                        "../../tests/fixtures/cgroup/",
                        $dir,
                        "/cpu.pressure"
                    )),
                ),
                (
                    "memory.pressure",
                    include_str!(concat!(
                        "../../tests/fixtures/cgroup/",
                        $dir,
                        "/memory.pressure"
                    )),
                ),
                (
                    "io.pressure",
                    include_str!(concat!(
                        "../../tests/fixtures/cgroup/",
                        $dir,
                        "/io.pressure"
                    )),
                ),
            ],
            later: [
                (
                    "cpu.stat",
                    include_str!(concat!(
                        "../../tests/fixtures/cgroup/",
                        $dir,
                        "/cpu.stat.later"
                    )),
                ),
                (
                    "memory.current",
                    include_str!(concat!(
                        "../../tests/fixtures/cgroup/",
                        $dir,
                        "/memory.current.later"
                    )),
                ),
                (
                    "io.stat",
                    include_str!(concat!(
                        "../../tests/fixtures/cgroup/",
                        $dir,
                        "/io.stat.later"
                    )),
                ),
            ],
        }
    };
}

fn groups() -> [(&'static str, Group); 4] {
    [
        ("ubuntu unit", group!("ubuntu-24.04/ssh.service")),
        ("ubuntu container", group!("ubuntu-24.04/docker-scope")),
        ("fedora unit", group!("fedora-45/sshd.service")),
        ("fedora container", group!("fedora-45/docker-scope")),
    ]
}

/// A reading made of the first files with the counters of the second.
fn later(group: &Group) -> Usage {
    let mut files = group.files.to_vec();
    for (name, text) in group.later {
        if let Some(slot) = files.iter_mut().find(|(n, _)| *n == name) {
            slot.1 = text;
        }
    }
    Usage::from_files(files)
}

#[test]
fn every_file_of_every_captured_cgroup_is_read() {
    for (name, group) in groups() {
        let usage = Usage::from_files(group.files);
        assert!(usage.cpu.unwrap().usage_usec > 0, "{name}");
        assert!(usage.memory_current.unwrap() > 0, "{name}");
        assert!(usage.memory_max.is_some(), "{name}");
        assert!(usage.memory_stat.is_some(), "{name}");
        assert!(usage.memory_events.is_some(), "{name}");
        assert!(!usage.io.is_empty(), "{name}");
        assert!(usage.pids.unwrap() >= 1, "{name}");
        assert!(usage.cpu_pressure.is_some(), "{name}");
        assert!(usage.memory_pressure.is_some(), "{name}");
        assert!(usage.io_pressure.is_some(), "{name}");
        let no_cache = usage.memory_without_cache().unwrap();
        assert!(no_cache <= usage.memory_current.unwrap(), "{name}");
    }
}

#[test]
fn the_ubuntu_container_has_its_limit_and_memory_without_cache() {
    let group = group!("ubuntu-24.04/docker-scope");
    let usage = Usage::from_files(group.files);
    assert_eq!(usage.memory_max, Some(MemoryMax::Bytes(64 * 1024 * 1024)));
    assert_eq!(usage.memory_current, Some(7077888));
    let stat = usage.memory_stat.unwrap();
    assert_eq!(
        usage.memory_without_cache(),
        Some(7077888 - stat.inactive_file)
    );
    let unit = Usage::from_files(group!("ubuntu-24.04/ssh.service").files);
    assert_eq!(unit.memory_max, Some(MemoryMax::Unlimited));
    assert_eq!(unit.memory_max.and_then(MemoryMax::bytes), None);
}

#[test]
fn the_fedora_container_reports_its_limit_hits() {
    let usage = Usage::from_files(group!("fedora-45/docker-scope").files);
    let events = usage.memory_events.unwrap();
    assert_eq!((events.max, events.oom_kill), (402, 0));
}

#[test]
fn rates_between_two_real_readings_are_sane() {
    for (name, group) in groups() {
        let (a, b) = (Usage::from_files(group.files), later(&group));
        let rates = usage_rates(&a, &b, 5.0);
        let cpu = rates.cpu_percent.unwrap();
        assert!((0.0..=400.0).contains(&cpu), "{name}: {cpu}");
        assert!(rates.read_bytes_per_sec.unwrap() >= 0.0, "{name}");
        assert!(rates.write_bytes_per_sec.unwrap() < 1e10, "{name}");
        let back = usage_rates(&b, &a, 5.0);
        if b.cpu.unwrap().usage_usec > a.cpu.unwrap().usage_usec {
            assert_eq!(back.cpu_percent, None, "{name}: restarted container");
        }
    }
}

#[test]
fn a_missing_file_is_unknown_not_zero() {
    let usage = Usage::from_files([("memory.current", "4096\n"), ("nonsense", "1")]);
    assert_eq!(usage.cpu, None);
    assert_eq!(usage.memory_without_cache(), None);
    let rates = usage_rates(&usage, &usage, 5.0);
    assert_eq!(rates.cpu_percent, None);
    assert_eq!(rates.cpu_pressure_percent, None);
    assert_eq!(
        rates.read_bytes_per_sec,
        Some(0.0),
        "no io.stat line is no I/O"
    );
}

#[test]
fn the_captured_hosts_are_unified_and_the_hand_written_ones_are_not() {
    for dir in ["ubuntu-24.04", "fedora-45"] {
        let mounts = match dir {
            "ubuntu-24.04" => include_str!("../../tests/fixtures/cgroup/ubuntu-24.04/mounts"),
            _ => include_str!("../../tests/fixtures/cgroup/fedora-45/mounts"),
        };
        assert_eq!(detect(mounts), CgroupVersion::V2, "{dir}");
    }
    let self_cgroup = include_str!("../../tests/fixtures/cgroup/ubuntu-24.04/self-cgroup");
    assert_eq!(detect_from_proc_cgroup(self_cgroup), CgroupVersion::V2);
    let path = parse_proc_cgroup(self_cgroup).unwrap();
    assert!(
        matches!(classify(&path), CgroupKind::Session { .. }),
        "{path}"
    );
    let fedora = include_str!("../../tests/fixtures/cgroup/fedora-45/self-cgroup");
    assert_eq!(detect_from_proc_cgroup(fedora), CgroupVersion::V2);

    let v1 = include_str!("../../tests/fixtures/cgroup/v1-hand-written/mounts");
    assert_eq!(detect(v1), CgroupVersion::V1);
    let v1_self = include_str!("../../tests/fixtures/cgroup/v1-hand-written/self-cgroup");
    assert_eq!(detect_from_proc_cgroup(v1_self), CgroupVersion::V1);
    assert_eq!(parse_proc_cgroup(v1_self), None);
    let hybrid = include_str!("../../tests/fixtures/cgroup/hybrid-hand-written/mounts");
    assert_eq!(detect(hybrid), CgroupVersion::Hybrid);
    let hybrid_self = include_str!("../../tests/fixtures/cgroup/hybrid-hand-written/self-cgroup");
    assert_eq!(detect_from_proc_cgroup(hybrid_self), CgroupVersion::Hybrid);
    assert!(!detect(hybrid).is_supported());
}

#[test]
fn windows_line_ends_read_like_unix_ones() {
    let group = group!("fedora-45/sshd.service");
    let crlf: Vec<(&str, String)> = group
        .files
        .iter()
        .map(|(name, text)| (*name, text.replace('\n', "\r\n")))
        .collect();
    let usage = Usage::from_files(crlf.iter().map(|(n, t)| (*n, t.as_str())));
    assert_eq!(usage, Usage::from_files(group.files));
    let mounts = include_str!("../../tests/fixtures/cgroup/fedora-45/mounts").replace('\n', "\r\n");
    assert_eq!(detect(&mounts), CgroupVersion::V2);
}

/// Every parser over every prefix of every fixture and over hostile text:
/// none panics, whatever it returns.
#[test]
fn cut_empty_and_garbage_input_never_panics() {
    let mut texts: Vec<String> = Vec::new();
    for (_, group) in groups() {
        for (_, text) in group.files {
            texts.extend(
                (0..text.len())
                    .step_by(3)
                    .map(|cut| text[..cut].to_string()),
            );
        }
    }
    texts.extend(
        [
            "",
            "\n",
            "max max",
            "18446744073709551616",
            "8:0 rbytes=1=2 ==",
            ":::",
            "0::",
            "usage_usec 1 2\nusage_usec\n",
            "\u{202e}docker-\u{e9}.scope",
            "x".repeat(10_000).as_str(),
        ]
        .map(String::from),
    );
    for text in &texts {
        let _ = Usage::from_files(FILES.map(|name| (name, text.as_str())));
        let _ = detect(text);
        let _ = detect_from_proc_cgroup(text);
        let _ = parse_proc_cgroup(text);
        let _ = classify(text).subject();
    }
}
