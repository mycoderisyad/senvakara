//! The values the UI shows, from two reads captured on an Ubuntu 24.04
//! host (monitor-core's usage fixtures), against what `docker stats
//! --no-stream` and `systemd-cgtop` showed in the same SSH session.

use super::*;

const FIRST: &str =
    include_str!("../../../../monitor-core/tests/fixtures/scan/usage-ubuntu-24.04-first.txt");
const SECOND: &str =
    include_str!("../../../../monitor-core/tests/fixtures/scan/usage-ubuntu-24.04-second.txt");

const REDIS: &str = "41a654d73be2dcfea3cd60207c04b841b18835a531b1260f93a308864ceee590";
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
            server: senvakara_monitor_core::scan::SiteServer::Nginx,
            name: "shop.example.com".into(),
        },
    ]
}

fn read(text: &str) -> UsageRead {
    senvakara_monitor_core::scan::parse_usage(text, &targets())
}

#[test]
fn the_first_read_gives_memory_and_says_cpu_needs_a_second() {
    let mut prev = Previous::default();
    let (metrics, uses) = measure(&mut prev, &read(FIRST), &targets());
    assert_eq!(metrics.cpu_percent, None);
    assert_eq!(metrics.cpu_count, 2);
    let redis = &uses[3];
    assert_eq!(redis.state, UseState::Measured);
    assert_eq!(redis.cpu_percent, None);
    assert_eq!(redis.reason.as_deref(), Some(SECOND_READ));
    assert!(redis.memory_bytes.is_some());
}

#[test]
fn the_second_read_matches_docker_stats_and_systemd_cgtop() {
    let mut prev = Previous::default();
    measure(&mut prev, &read(FIRST), &targets());
    let (metrics, uses) = measure(&mut prev, &read(SECOND), &targets());
    assert!(metrics.cpu_percent.is_some(), "host CPU from the two reads");

    // docker stats: redis 5.074MiB of 96MiB, 6 pids.
    let redis = &uses[3];
    assert_eq!(redis.state, UseState::Measured);
    assert_eq!(redis.reason, None);
    let mib = redis.memory_bytes.unwrap() as f64 / MIB;
    assert!((mib - 5.074).abs() < 0.01, "{mib}");
    assert_eq!(redis.memory_limit, Some(96 * 1024 * 1024));
    assert_eq!(redis.pids, Some(6));
    // systemd-cgtop over five seconds inside the window: 2.2 %.
    let cpu = redis.cpu_percent.unwrap();
    assert!((0.5..6.0).contains(&cpu), "{cpu}");

    // The project: the six containers of docker stats summed,
    // 5.941 + 5.859 + 12.7 + 4.078 + 43.98 + 5.074 MiB, 52 pids.
    let project = &uses[2];
    assert_eq!(project.state, UseState::Measured);
    let mib = project.memory_bytes.unwrap() as f64 / MIB;
    assert!((mib - 77.63).abs() < 0.05, "{mib}");
    assert_eq!(project.pids, Some(52));
    assert!(!project.approximate);

    let unit = &uses[0];
    assert_eq!(unit.state, UseState::Measured);
    assert!(unit.cpu_percent.unwrap() < 0.5);
}

#[test]
fn a_bare_process_is_marked_approximate() {
    let mut prev = Previous::default();
    measure(&mut prev, &read(FIRST), &targets());
    let (_, uses) = measure(&mut prev, &read(SECOND), &targets());
    let haveged = &uses[5];
    assert!(haveged.approximate);
    assert_eq!(haveged.memory_bytes, Some(5084 * 1024));
    assert_eq!(haveged.pids, Some(1));
    assert!(haveged.cpu_percent.unwrap() < 0.5);
    assert!(haveged
        .reason
        .as_deref()
        .unwrap()
        .starts_with("Approximate"));
}

#[test]
fn gone_site_and_cut_targets_say_why() {
    let mut prev = Previous::default();
    let (_, uses) = measure(&mut prev, &read(FIRST), &targets());
    assert_eq!(uses[1].state, UseState::Gone);
    assert_eq!(
        uses[1].reason.as_deref(),
        Some("nope.service is not running")
    );
    assert_eq!(uses[6].state, UseState::Gone);
    assert_eq!(uses[7].state, UseState::NotMeasured);

    let cut = &SECOND[..SECOND.find("@@C 3").unwrap()];
    let (_, uses) = measure(&mut prev, &read(cut), &targets());
    assert_eq!(uses[3].state, UseState::Unavailable);
    assert_eq!(uses[3].reason.as_deref(), Some("The read was cut short"));
}

#[test]
fn a_container_that_vanished_between_reads_is_gone() {
    let mut prev = Previous::default();
    measure(&mut prev, &read(FIRST), &targets());
    // The container was removed: its cgroup directory is not there.
    let start = SECOND.find("@@C 3").unwrap();
    let end = SECOND.find("@@C 4").unwrap();
    let vanished = format!("{}@@C 3\n@@GONE\n{}", &SECOND[..start], &SECOND[end..]);
    let (_, uses) = measure(&mut prev, &read(&vanished), &targets());
    assert_eq!(uses[3].state, UseState::Gone);
    assert_eq!(uses[3].cpu_percent, None);
    assert_eq!(uses[3].memory_bytes, None);
}

#[test]
fn a_cgroup_v1_host_says_not_supported_for_services_only() {
    let targets = [
        Locator::Unit("nginx.service".into()),
        Locator::Comm("node".into()),
    ];
    let text = "@@USE 1\n@@CLK 100\n@@UPTIME 100\n@@MOUNTS\n\
        cgroup /sys/fs/cgroup/memory cgroup rw,memory 0 0\n@@HOST\n\
        @@C 0\n@@GONE\n@@C 1\n@@P 42\n\
        42 (node) S 1 42 42 0 -1 0 0 0 0 0 10 5 0 0 20 0 1 0 500 0 0\n\
        VmRSS:\t 1000 kB\n@@END\n";
    let read = senvakara_monitor_core::scan::parse_usage(text, &targets);
    let (_, uses) = measure(&mut Previous::default(), &read, &targets);
    assert_eq!(uses[0].state, UseState::NotSupported);
    assert!(uses[0].reason.as_deref().unwrap().contains("cgroup v2"));
    assert_eq!(
        uses[1].state,
        UseState::Measured,
        "a process tree needs no cgroup"
    );
    assert_eq!(uses[1].memory_bytes, Some(1000 * 1024));
}

#[test]
fn a_reboot_between_reads_gives_no_rate() {
    let mut prev = Previous::default();
    measure(&mut prev, &read(SECOND), &targets());
    // FIRST has the smaller uptime: the clock went back.
    let (metrics, uses) = measure(&mut prev, &read(FIRST), &targets());
    assert_eq!(metrics.cpu_percent, None);
    assert_eq!(uses[3].cpu_percent, None);
}
