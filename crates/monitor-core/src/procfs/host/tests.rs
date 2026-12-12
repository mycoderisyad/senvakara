//! The host metrics give the values the `senvakara-metrics` crate gave.
//!
//! Inputs: the sample of that crate's tests (its tests are kept below
//! under their old names), and [`LINUX_COMMAND`] output assembled from the
//! `/proc` files captured on Ubuntu 24.04 and Fedora 45
//! (`tests/fixtures/proc/`). `df` and `nproc` were not run on those hosts,
//! so their sections below are written by hand in the documented format.

use super::*;

const SAMPLE: &str = include_str!("../../../tests/fixtures/proc/metrics-sample.txt");

macro_rules! command_output {
    ($dir:literal, $later:literal, $df:expr) => {
        concat!(
            include_str!(concat!(
                "../../../tests/fixtures/proc/",
                $dir,
                "/stat",
                $later
            )),
            include_str!(concat!("../../../tests/fixtures/proc/", $dir, "/meminfo")),
            include_str!(concat!(
                "../../../tests/fixtures/proc/",
                $dir,
                "/uptime",
                $later
            )),
            include_str!(concat!("../../../tests/fixtures/proc/", $dir, "/loadavg")),
            include_str!(concat!(
                "../../../tests/fixtures/proc/",
                $dir,
                "/net-dev",
                $later
            )),
            $df,
        )
    };
}

macro_rules! df_ubuntu {
    () => {
        "@@DF
Filesystem     1-blocks        Used    Available Capacity Mounted on
/dev/sda       25821052928 4011012096 20737626112      17% /
@@NPROC
1
"
    };
}
macro_rules! df_fedora {
    () => {
        "@@DF
Filesystem     1-blocks        Used    Available Capacity Mounted on
/dev/sda3      254356226048 41178578944 211875520512      17% /
@@NPROC
2
"
    };
}

const UBUNTU: &str = command_output!("ubuntu-24.04", "", df_ubuntu!());
const UBUNTU_LATER: &str = command_output!("ubuntu-24.04", ".later", df_ubuntu!());
const FEDORA: &str = command_output!("fedora-45", "", df_fedora!());
const FEDORA_LATER: &str = command_output!("fedora-45", ".later", df_fedora!());

/// What `senvakara-metrics` returned for the two captured hosts (its
/// `parse_linux`, and `derive` over the two captures 5 s apart), recorded
/// before that crate was removed. Commit 81f28fb4 compared both crates
/// side by side over these inputs, every 7-byte prefix of them and odd
/// text, and found them equal.
#[test]
fn the_captured_hosts_give_the_values_of_senvakara_metrics() {
    let ubuntu = parse_linux(UBUNTU);
    assert_eq!(
        ubuntu,
        Snapshot {
            cpu_total: 735505,
            cpu_idle: 716084,
            cpu_count: 1,
            mem_total: 1008181248,
            mem_available: 615759872,
            swap_total: 520089600,
            swap_free: 501215232,
            uptime_secs: 7372.49,
            load1: 0.0,
            net_rx: 221599170,
            net_tx: 76816824,
            disk_total: 25821052928,
            disk_used: 4011012096,
        }
    );
    assert_eq!(
        derive(&parse_linux(UBUNTU_LATER), Some((&ubuntu, 5.0)), true),
        Metrics {
            cpu_percent: Some(0.7984031936127743),
            cpu_count: 1,
            mem_used: 392421376,
            mem_total: 1008181248,
            swap_used: 18874368,
            swap_total: 520089600,
            disk_used: 4011012096,
            disk_total: 25821052928,
            net_rx_per_sec: Some(43.2),
            net_tx_per_sec: Some(4146.8),
            uptime_secs: 7377.51,
            load1: Some(0.0),
        }
    );
    let fedora = parse_linux(FEDORA);
    assert_eq!(
        fedora,
        Snapshot {
            cpu_total: 36075515,
            cpu_idle: 35675840,
            cpu_count: 2,
            mem_total: 7738777600,
            mem_available: 6613766144,
            swap_total: 7738486784,
            swap_free: 7738486784,
            uptime_secs: 180550.57,
            load1: 0.0,
            net_rx: 46014182,
            net_tx: 62617837,
            disk_total: 254356226048,
            disk_used: 41178578944,
        }
    );
    assert_eq!(
        derive(&parse_linux(FEDORA_LATER), Some((&fedora, 5.0)), true),
        Metrics {
            cpu_percent: Some(1.5794669299111548),
            cpu_count: 2,
            mem_used: 1125011456,
            mem_total: 7738777600,
            swap_used: 0,
            swap_total: 7738486784,
            disk_used: 41178578944,
            disk_total: 254356226048,
            net_rx_per_sec: Some(280.8),
            net_tx_per_sec: Some(5342.8),
            uptime_secs: 180555.64,
            load1: Some(0.0),
        }
    );
}

#[test]
fn going_back_in_time_is_a_restart_and_gives_no_rates() {
    let m = derive(
        &parse_linux(UBUNTU),
        Some((&parse_linux(UBUNTU_LATER), 5.0)),
        true,
    );
    assert_eq!(
        (m.cpu_percent, m.net_rx_per_sec, m.net_tx_per_sec),
        (None, None, None)
    );
    assert_eq!(m.uptime_secs, 7372.49);
}

#[test]
fn parses_fedora_sample() {
    let s = parse_linux(SAMPLE);
    assert_eq!(
        s.cpu_total,
        19400 + 450 + 17813 + 3173118 + 4596 + 8279 + 5932
    );
    assert_eq!(s.cpu_idle, 3173118 + 4596);
    assert_eq!(s.mem_total, 7557408 * 1024);
    assert_eq!(s.mem_available, 6024200 * 1024);
    assert_eq!(s.uptime_secs, 16158.24);
    assert_eq!(s.load1, 1.03);
    assert_eq!((s.net_rx, s.net_tx), (1000, 2000), "loopback excluded");
    assert_eq!(s.disk_total, 237279117312);
    assert_eq!(s.disk_used, 69628162048);
    assert_eq!(s.cpu_count, 2);
}

#[test]
fn derives_rates_from_two_snapshots() {
    let a = Snapshot {
        cpu_total: 1000,
        cpu_idle: 800,
        net_rx: 0,
        net_tx: 0,
        mem_total: 100,
        mem_available: 40,
        ..Default::default()
    };
    let b = Snapshot {
        cpu_total: 1100,
        cpu_idle: 850,
        net_rx: 5000,
        net_tx: 1000,
        mem_total: 100,
        mem_available: 40,
        ..Default::default()
    };
    let m = derive(&b, Some((&a, 5.0)), true);
    assert_eq!(m.cpu_percent, Some(50.0));
    assert_eq!(m.net_rx_per_sec, Some(1000.0));
    assert_eq!(m.mem_used, 60);
    assert_eq!(derive(&b, None, false).cpu_percent, None);
}

#[test]
fn counter_reset_does_not_produce_negative_rates() {
    let a = Snapshot {
        net_rx: 5000,
        ..Default::default()
    };
    let b = Snapshot {
        net_rx: 10,
        ..Default::default()
    };
    assert_eq!(derive(&b, Some((&a, 5.0)), true).net_rx_per_sec, None);
}

#[test]
fn a_restarted_host_gets_no_rates_even_when_counters_grew() {
    let before = Snapshot {
        uptime_secs: 600.0,
        cpu_total: 1000,
        cpu_idle: 900,
        net_rx: 10,
        net_tx: 10,
        ..Default::default()
    };
    let after = Snapshot {
        uptime_secs: 30.0,
        cpu_total: 5000,
        cpu_idle: 4000,
        net_rx: 900_000,
        net_tx: 900_000,
        ..Default::default()
    };
    let m = derive(&after, Some((&before, 60.0)), true);
    assert_eq!((m.cpu_percent, m.net_rx_per_sec), (None, None));
    assert_eq!(m.uptime_secs, 30.0);
}

#[test]
fn host_values_become_host_series() {
    let m = derive(&parse_linux(SAMPLE), None, true);
    let samples = m.samples(1_700_000_000_000);
    let names: Vec<String> = samples.iter().map(|s| s.key.name()).collect();
    assert!(names.contains(&"host/memory.used".to_string()));
    assert!(names.contains(&"host/load.1m".to_string()));
    assert!(
        !names.contains(&"host/cpu.percent".to_string()),
        "no rate yet"
    );
    assert!(samples.iter().all(|s| s.at_ms == 1_700_000_000_000));
}
