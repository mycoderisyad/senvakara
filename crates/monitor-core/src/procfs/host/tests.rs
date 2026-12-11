//! The host metrics give the values the `senvakara-metrics` crate gave.
//!
//! Inputs: the sample of that crate's tests, and [`LINUX_COMMAND`] output
//! assembled from the `/proc` files captured on Ubuntu 24.04 and Fedora 45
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

/// Every input, and every prefix of it cut every 7 bytes (fixtures are
/// ASCII, so every cut is a character boundary).
fn inputs() -> Vec<String> {
    let mut all = Vec::new();
    for text in [SAMPLE, UBUNTU, UBUNTU_LATER, FEDORA, FEDORA_LATER] {
        for cut in (0..text.len()).step_by(7) {
            all.push(text[..cut].to_string());
        }
        all.push(text.to_string());
    }
    for odd in [
        "",
        "@@DF",
        "@@NPROC\nabc\n4\n\n",
        "cpu \ncpu x y z\nMemTotal:\n lo:\n: 1 2 3 4 5 6 7 8 9\n",
        "1 2 3 4/5 6\n0 0\n5 6\n",
        "\r\n\r\ncpu  1 2 3 4 5\r\nMemTotal: 10 kB\r\n",
    ] {
        all.push(odd.to_string());
    }
    all
}

fn json<T: Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn every_input_gives_what_senvakara_metrics_gave() {
    for text in inputs() {
        let old = senvakara_metrics::parse_linux(&text);
        let new = parse_linux(&text);
        assert_eq!(json(&old), json(&new), "parse of {text:?}");
    }
    let pairs = [
        (SAMPLE, SAMPLE),
        (UBUNTU, UBUNTU_LATER),
        (FEDORA, FEDORA_LATER),
        (UBUNTU_LATER, UBUNTU),
    ];
    for (a, b) in pairs {
        let (old_a, old_b) = (
            senvakara_metrics::parse_linux(a),
            senvakara_metrics::parse_linux(b),
        );
        let (new_a, new_b) = (parse_linux(a), parse_linux(b));
        for (secs, load) in [(5.0, true), (0.0, false), (0.001, true)] {
            let old = senvakara_metrics::derive(&old_b, Some((&old_a, secs)), load);
            let new = derive(&new_b, Some((&new_a, secs)), load);
            if restarted(new_a.uptime_secs, new_b.uptime_secs) {
                // The one intended change: no rates across a restart.
                assert_eq!(new.cpu_percent, None);
                assert_eq!(new.net_rx_per_sec, None);
                continue;
            }
            assert_eq!(json(&old), json(&new), "derive with {secs} s");
        }
        let old = senvakara_metrics::derive(&old_b, None, true);
        assert_eq!(json(&old), json(&derive(&new_b, None, true)));
    }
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
fn the_captured_hosts_read_as_expected() {
    let ubuntu = parse_linux(UBUNTU);
    assert_eq!(
        ubuntu.cpu_total,
        14439 + 764 + 4079 + 715182 + 902 + 32 + 107
    );
    assert_eq!(ubuntu.mem_total, 984552 * 1024);
    assert_eq!(ubuntu.uptime_secs, 7372.49);
    assert_eq!(ubuntu.net_rx, 221598666 + 252 + 126 + 126);
    assert_eq!(ubuntu.cpu_count, 1);
    let fedora = parse_linux(FEDORA);
    assert_eq!(fedora.cpu_count, 2);
    assert_eq!(fedora.net_tx, 60937449 + 1680388);
    let m = derive(&parse_linux(FEDORA_LATER), Some((&fedora, 5.0)), true);
    let cpu = m.cpu_percent.unwrap();
    assert!((0.0..=100.0).contains(&cpu), "{cpu}");
    assert!(m.net_rx_per_sec.unwrap() >= 0.0);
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
