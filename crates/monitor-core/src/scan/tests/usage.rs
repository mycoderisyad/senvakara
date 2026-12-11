//! The usage read against two readings about six seconds apart on an
//! Ubuntu 24.04 host with a Compose app of six containers (ids, names and
//! images replaced). Between the two readings the same SSH session ran
//! `systemd-cgtop -b -r -n 2 -d 5` and, after the second,
//! `docker stats --no-stream`; their figures are the ones written below.
//! A third reading is of the other Ubuntu host as an unprivileged user.

use super::*;
use crate::cgroup::{usage_rates, CgroupVersion, Usage};
use crate::procfs::{tree_cpu_percent, tree_rss, ProcSample};

const FIRST: &str = include_str!("../../../tests/fixtures/scan/usage-ubuntu-24.04-first.txt");
const SECOND: &str = include_str!("../../../tests/fixtures/scan/usage-ubuntu-24.04-second.txt");
const UNPRIVILEGED: &str =
    include_str!("../../../tests/fixtures/scan/usage-ubuntu-24.04-unprivileged.txt");

/// The redis container of the Compose project, by its replaced id.
const REDIS: &str = "41a654d73be2dcfea3cd60207c04b841b18835a531b1260f93a308864ceee590";
/// The postgres container of the same project.
const POSTGRES: &str = "fa72248799a7fbe6dd1f7dbba9668c6effaaa68a414ff89b6ec7410dfe314cdc";

const MIB: f64 = 1024.0 * 1024.0;

fn targets() -> Vec<Locator> {
    vec![
        Locator::Unit("ssh.service".into()),
        Locator::Unit("nope.service".into()),
        Locator::Compose("shop".into()),
        Locator::Container(REDIS.into()),
        Locator::Port(22),
        Locator::Comm("haveged".into()),
        Locator::Port(9),
        Locator::Site {
            server: SiteServer::Nginx,
            name: "shop.example.com".into(),
        },
    ]
}

fn cgroup(read: &TargetRead) -> &Usage {
    match read {
        TargetRead::Cgroup { usage } => usage,
        other => panic!("not a cgroup read: {other:?}"),
    }
}

fn member<'a>(read: &'a TargetRead, id: &str) -> &'a Usage {
    match read {
        TargetRead::Members { members } => {
            &members
                .iter()
                .find(|(seen, _)| seen == id)
                .unwrap_or_else(|| panic!("no member {id}"))
                .1
        }
        other => panic!("not a project read: {other:?}"),
    }
}

fn processes(read: &TargetRead) -> &[ProcSample] {
    match read {
        TargetRead::Processes { processes } => processes,
        other => panic!("not a process read: {other:?}"),
    }
}

#[test]
fn every_kind_of_target_reads_as_what_it_is() {
    let targets = targets();
    let read = parse_usage(FIRST, &targets);
    assert_eq!(read.cgroup, CgroupVersion::V2);
    assert_eq!(read.clk_tck, Some(100));
    assert!(read.uptime_secs.is_some());
    assert_eq!(read.host.cpu_count, 2, "the host snapshot rides along");
    assert_eq!(read.host.mem_total, 4_009_864 * 1024);
    assert_eq!(read.targets.len(), targets.len());
    cgroup(&read.targets[0]);
    assert_eq!(read.targets[1], TargetRead::Gone, "no such unit");
    match &read.targets[2] {
        TargetRead::Members { members } => assert_eq!(members.len(), 6),
        other => panic!("{other:?}"),
    }
    cgroup(&read.targets[3]);
    let sshd = processes(&read.targets[4]);
    assert!(sshd.len() >= 2, "sshd and its sessions: {sshd:?}");
    assert_eq!(processes(&read.targets[5]).len(), 1);
    assert_eq!(read.targets[6], TargetRead::Gone, "nobody listens on 9");
    assert_eq!(read.targets[7], TargetRead::NotMeasured);
}

#[test]
fn container_memory_and_pids_match_docker_stats() {
    let targets = targets();
    let read = parse_usage(SECOND, &targets);
    // `docker stats --no-stream`: redis 5.074MiB 6 pids, postgres
    // 43.98MiB 13 pids. Docker leaves out the inactive file cache.
    let redis = cgroup(&read.targets[3]);
    let mib = redis.memory_without_cache().unwrap() as f64 / MIB;
    assert!((mib - 5.074).abs() < 0.01, "{mib}");
    assert_eq!(redis.pids, Some(6));
    let postgres = member(&read.targets[2], POSTGRES);
    let mib = postgres.memory_without_cache().unwrap() as f64 / MIB;
    assert!((mib - 43.98).abs() < 0.01, "{mib}");
    assert_eq!(postgres.pids, Some(13));
    // The project member and the container on its own are one cgroup.
    assert_eq!(member(&read.targets[2], REDIS), redis);
}

#[test]
fn unit_memory_matches_systemd_cgtop() {
    let read = parse_usage(SECOND, &targets());
    // `systemd-cgtop` shows memory.current: 8777728 for ssh.service in its
    // second pass, read a moment before this one.
    let current = cgroup(&read.targets[0]).memory_current.unwrap() as f64;
    assert!((current / 8_777_728.0 - 1.0).abs() < 0.01, "{current}");
}

#[test]
fn cpu_between_two_readings_is_close_to_what_the_tools_saw() {
    let targets = targets();
    let first = parse_usage(FIRST, &targets);
    let second = parse_usage(SECOND, &targets);
    let secs = second.uptime_secs.unwrap() - first.uptime_secs.unwrap();
    assert!((5.0..8.0).contains(&secs), "{secs}");
    // systemd-cgtop over the five seconds inside this window: postgres
    // 1.7 %, redis 2.2 %, haveged 0.0 %. The windows differ, so only the
    // scale is compared.
    let postgres = usage_rates(
        member(&first.targets[2], POSTGRES),
        member(&second.targets[2], POSTGRES),
        secs,
    );
    let cpu = postgres.cpu_percent.unwrap();
    assert!((0.5..3.5).contains(&cpu), "{cpu}");
    let redis = usage_rates(cgroup(&first.targets[3]), cgroup(&second.targets[3]), secs);
    let cpu = redis.cpu_percent.unwrap();
    assert!((0.5..6.0).contains(&cpu), "{cpu}");
    let ssh = usage_rates(cgroup(&first.targets[0]), cgroup(&second.targets[0]), secs);
    assert!(ssh.cpu_percent.unwrap() < 0.5);
    let haveged = tree_cpu_percent(
        processes(&first.targets[5]),
        processes(&second.targets[5]),
        secs,
        second.clk_tck.unwrap(),
    );
    assert!(haveged.unwrap() < 0.5);
    // VmRSS of haveged: 5084 kB.
    assert_eq!(tree_rss(processes(&second.targets[5])), Some(5084 * 1024));
}

#[test]
fn a_cut_read_marks_the_blocks_it_never_reached() {
    let targets = targets();
    let cut = &SECOND[..SECOND.find("@@C 3").unwrap()];
    let read = parse_usage(cut, &targets);
    cgroup(&read.targets[0]);
    assert!(read.targets[3..].iter().all(|t| *t == TargetRead::Missing));
    for end in (0..SECOND.len()).step_by(89) {
        if SECOND.is_char_boundary(end) {
            let _ = parse_usage(&SECOND[..end], &targets);
        }
    }
}

#[test]
fn as_an_unprivileged_user_docker_is_refused_and_a_root_port_has_no_pid() {
    // The second Ubuntu host, run as `nobody`: cgroup files are readable,
    // `docker ps` is refused and `ss -p` hides root's nginx.
    let targets = [
        Locator::Unit("nginx.service".into()),
        Locator::Unit("nope.service".into()),
        Locator::Compose("blog".into()),
        Locator::Container(REDIS.into()),
        Locator::Port(80),
        Locator::Comm("haveged".into()),
        Locator::Port(9),
        Locator::Site {
            server: SiteServer::Nginx,
            name: "shop.example.com".into(),
        },
    ];
    let read = parse_usage(UNPRIVILEGED, &targets);
    assert_eq!(read.cgroup, CgroupVersion::V2);
    assert!(cgroup(&read.targets[0]).memory_current.is_some());
    assert_eq!(read.targets[2], TargetRead::Denied);
    assert_eq!(read.targets[3], TargetRead::Gone, "not on this host");
    assert_eq!(read.targets[4], TargetRead::NoPid);
    assert_eq!(processes(&read.targets[5]).len(), 1);
    assert_eq!(read.targets[7], TargetRead::NotMeasured);
}

#[test]
fn refused_docker_and_a_port_of_another_user_say_so() {
    let targets = [Locator::Compose("shop".into()), Locator::Port(8080)];
    let text = "@@USE 1\n@@C 0\n@@DENIED\n@@C 1\n@@NOPID\n@@END\n";
    let read = parse_usage(text, &targets);
    assert_eq!(read.targets, [TargetRead::Denied, TargetRead::NoPid]);
    assert_eq!(read.cgroup, CgroupVersion::Unknown);
}

#[test]
fn a_cgroup_v1_host_is_detected_from_the_mounts() {
    let text = "@@USE 1\n@@MOUNTS\n\
        cgroup /sys/fs/cgroup/memory cgroup rw,memory 0 0\n\
        cgroup /sys/fs/cgroup/cpu,cpuacct cgroup rw,cpu,cpuacct 0 0\n@@END\n";
    let read = parse_usage(text, &[]);
    assert_eq!(read.cgroup, CgroupVersion::V1);
    assert!(!read.cgroup.is_supported());
}

#[test]
fn a_block_index_out_of_range_or_repeated_is_ignored() {
    let targets = [Locator::Unit("a.service".into())];
    let text = "@@C 0\n@@GONE\n@@C 0\n@@F memory.current\n5\n@@C 7\n@@F x\n@@END\n";
    let read = parse_usage(text, &targets);
    assert_eq!(read.targets, [TargetRead::Gone]);
}

#[test]
fn the_script_passes_each_locator_as_one_quoted_word() {
    let targets = [
        Locator::Unit(r"app\x2dweb.service".into()),
        Locator::Comm("node".into()),
        Locator::Port(3000),
        Locator::Container(REDIS.into()),
    ];
    let script = usage_script(&targets);
    assert!(script.contains(r"unit_cg 'app\x2dweb.service'"));
    assert!(script.contains("comm_tree node\n"));
    assert!(script.contains("port_tree 3000\n"));
    assert!(script.contains(&format!("ctr_cg {REDIS}\n")));
    assert!(
        script.starts_with("exec </dev/null"),
        "docker must not eat stdin"
    );
    assert!(script.ends_with("echo '@@END'\n"));
    for file in crate::cgroup::FILES {
        assert!(script.contains(file), "{file}");
    }
}
