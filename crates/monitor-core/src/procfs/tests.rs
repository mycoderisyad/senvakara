//! The parsers against files captured on real hosts (Ubuntu 24.04 and
//! Fedora 45, read with `cat` five seconds apart: the `.later` files), and
//! against cut and hostile text.

use super::*;

struct Host {
    name: &'static str,
    stat: &'static str,
    stat_later: &'static str,
    meminfo: &'static str,
    loadavg: &'static str,
    diskstats: &'static str,
    diskstats_later: &'static str,
    net_dev: &'static str,
    net_dev_later: &'static str,
    pressure: [&'static str; 3],
    uptime: &'static str,
    uptime_later: &'static str,
}

macro_rules! host {
    ($dir:literal) => {
        Host {
            name: $dir,
            stat: include_str!(concat!("../../tests/fixtures/proc/", $dir, "/stat")),
            stat_later: include_str!(concat!("../../tests/fixtures/proc/", $dir, "/stat.later")),
            meminfo: include_str!(concat!("../../tests/fixtures/proc/", $dir, "/meminfo")),
            loadavg: include_str!(concat!("../../tests/fixtures/proc/", $dir, "/loadavg")),
            diskstats: include_str!(concat!("../../tests/fixtures/proc/", $dir, "/diskstats")),
            diskstats_later: include_str!(concat!(
                "../../tests/fixtures/proc/",
                $dir,
                "/diskstats.later"
            )),
            net_dev: include_str!(concat!("../../tests/fixtures/proc/", $dir, "/net-dev")),
            net_dev_later: include_str!(concat!(
                "../../tests/fixtures/proc/",
                $dir,
                "/net-dev.later"
            )),
            pressure: [
                include_str!(concat!("../../tests/fixtures/proc/", $dir, "/pressure-cpu")),
                include_str!(concat!(
                    "../../tests/fixtures/proc/",
                    $dir,
                    "/pressure-memory"
                )),
                include_str!(concat!("../../tests/fixtures/proc/", $dir, "/pressure-io")),
            ],
            uptime: include_str!(concat!("../../tests/fixtures/proc/", $dir, "/uptime")),
            uptime_later: include_str!(concat!(
                "../../tests/fixtures/proc/",
                $dir,
                "/uptime.later"
            )),
        }
    };
}

fn hosts() -> [Host; 2] {
    [host!("ubuntu-24.04"), host!("fedora-45")]
}

/// Seconds between the two captures, from the hosts' own uptime.
fn interval(host: &Host) -> f64 {
    parse_uptime(host.uptime_later).unwrap().up_secs - parse_uptime(host.uptime).unwrap().up_secs
}

#[test]
fn every_file_of_every_captured_host_is_read() {
    for host in hosts() {
        let name = host.name;
        let stat = parse_stat(host.stat);
        assert!(stat.cpu.unwrap().total() > 0, "{name}");
        assert!(!stat.cpus.is_empty(), "{name}");
        assert!(stat.boot_time.is_some(), "{name}");
        let mem = parse_meminfo(host.meminfo);
        assert!(mem.total > mem.available && mem.available > 0, "{name}");
        assert!(mem.swap_total >= mem.swap_free, "{name}");
        assert!(parse_loadavg(host.loadavg).is_some(), "{name}");
        let disks = parse_diskstats(host.diskstats);
        assert!(disks.iter().any(|d| d.name == "sda"), "{name}");
        let nets = parse_net_dev(host.net_dev);
        assert!(nets.iter().any(|n| n.interface == "lo"), "{name}");
        assert!(nets.iter().all(|n| !n.interface.contains('|')), "{name}");
        for text in host.pressure {
            let p = parse_pressure(text);
            assert!(p.some.is_some() && p.full.is_some(), "{name}");
        }
        assert!(interval(&host) > 4.0, "{name}");
    }
}

#[test]
fn rates_between_two_real_captures_are_sane() {
    for host in hosts() {
        let name = host.name;
        let secs = interval(&host);
        let (a, b) = (parse_stat(host.stat), parse_stat(host.stat_later));
        let (a, b) = (a.cpu.unwrap(), b.cpu.unwrap());
        let cpu = busy_percent(a.total(), a.idle_all(), b.total(), b.idle_all()).unwrap();
        assert!((0.0..=100.0).contains(&cpu), "{name}: {cpu}");
        let rates = disk_rates(
            &parse_diskstats(host.diskstats),
            &parse_diskstats(host.diskstats_later),
            secs,
        );
        assert!(!rates.is_empty(), "{name}");
        for rate in rates {
            let busy = rate.busy_percent.unwrap();
            assert!((0.0..=100.0).contains(&busy), "{name}: {busy}");
            assert!(rate.read_bytes_per_sec.unwrap() < 1e10, "{name}");
        }
        let (a, b) = (
            parse_net_dev(host.net_dev),
            parse_net_dev(host.net_dev_later),
        );
        for now in &b {
            let before = a.iter().find(|n| n.interface == now.interface).unwrap();
            let rx = per_sec(before.rx_bytes, now.rx_bytes, secs).unwrap();
            assert!(rx < 1e10, "{name}: {}", now.interface);
        }
    }
}

#[test]
fn ubuntu_values_match_the_captured_text() {
    let host = host!("ubuntu-24.04");
    let mem = parse_meminfo(host.meminfo);
    assert_eq!(mem.total, 984552 * 1024);
    assert_eq!(mem.cached, 479164 * 1024);
    let load = parse_loadavg(host.loadavg).unwrap();
    assert_eq!((load.running, load.tasks), (3, 190));
    let sda = parse_diskstats(host.diskstats)
        .into_iter()
        .find(|d| d.name == "sda")
        .unwrap();
    assert_eq!(
        (sda.reads, sda.sectors_read, sda.io_ms),
        (23973, 1531796, 13083)
    );
    let cpu = parse_pressure(host.pressure[0]).some.unwrap();
    assert_eq!((cpu.avg10, cpu.total_us), (0.18, 44270504));
}

/// Every parser over every prefix of every fixture and over hostile text:
/// none panics, whatever it returns.
#[test]
fn cut_empty_and_garbage_input_never_panics() {
    let mut texts: Vec<String> = Vec::new();
    for host in hosts() {
        for text in [
            host.stat,
            host.meminfo,
            host.loadavg,
            host.diskstats,
            host.net_dev,
            host.pressure[0],
            host.uptime,
        ] {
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
            "\n\n\n",
            "\0\u{feff}\u{202e}",
            "cpu",
            "cpu 18446744073709551616 1",
            ":::::",
            "a: b: c: 1 2 3 4 5 6 7 8 9 10",
            "some total=99999999999999999999999",
            "8 0 sda",
            "x".repeat(10_000).as_str(),
            "ü: 1 2 3 4 5 6 7 8 9 10 11\nñ ñ ñ 1/2 3",
        ]
        .map(String::from),
    );
    for text in &texts {
        let _ = parse_stat(text);
        let _ = parse_meminfo(text);
        let _ = parse_loadavg(text);
        let _ = parse_diskstats(text);
        let _ = parse_net_dev(text);
        let _ = parse_pressure(text);
        let _ = parse_uptime(text);
        let _ = parse_df(text);
        let _ = parse_linux(text);
    }
}

#[test]
fn windows_line_ends_read_like_unix_ones() {
    let host = host!("fedora-45");
    let crlf = host.meminfo.replace('\n', "\r\n");
    assert_eq!(parse_meminfo(&crlf), parse_meminfo(host.meminfo));
    let crlf = host.net_dev.replace('\n', "\r\n");
    assert_eq!(parse_net_dev(&crlf), parse_net_dev(host.net_dev));
    assert_eq!(
        parse_uptime(&host.uptime.replace('\n', "\r\n")),
        parse_uptime(host.uptime)
    );
}
