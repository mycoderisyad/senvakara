//! `/proc` parsers of `procfs`, and the rates between two hostile readings.

use senvakara_monitor_core::procfs::{
    derive, disk_rates, parse_df, parse_diskstats, parse_linux, parse_loadavg, parse_meminfo,
    parse_net_dev, parse_pressure, parse_proc_stat, parse_stat, parse_uptime, parse_vm_rss,
    tree_cpu_percent, tree_rss, PressureLine, ProcSample,
};

use super::mutate::{debug_len, fixture, linear, run, text, Inputs, Rng};

/// Output bound of a parser that returns a fixed set of numbers: its
/// `Debug` text cannot grow with the input.
const FIXED: usize = 4096;

/// Intervals between two readings, the odd ones included.
const SECS: [f64; 7] = [5.0, 0.0, -1.0, f64::NAN, f64::INFINITY, 1e-300, 1e300];

fn both(file: &str) -> Vec<Vec<u8>> {
    ["ubuntu-24.04", "fedora-45"]
        .iter()
        .map(|host| fixture(&format!("proc/{host}/{file}")))
        .collect()
}

fn refs(files: &[Vec<u8>]) -> Vec<&[u8]> {
    files.iter().map(Vec::as_slice).collect()
}

/// The `/proc/<pid>/stat` and `status` lines of the usage read fixture.
fn process_lines() -> Vec<Vec<u8>> {
    let usage = text(&fixture("scan/usage-ubuntu-24.04-first.txt"));
    let lines: Vec<&str> = usage.lines().collect();
    lines
        .windows(3)
        .filter(|w| w[0].starts_with("@@P "))
        .map(|w| format!("{}\n{}\n", w[1], w[2]).into_bytes())
        .collect()
}

#[test]
fn the_host_dump_and_its_derived_metrics_survive_hostile_text() {
    let sample = fixture("proc/metrics-sample.txt");
    let mut dump = Vec::new();
    for file in ["stat", "meminfo", "uptime", "loadavg", "net-dev"] {
        dump.extend(fixture(&format!("proc/ubuntu-24.04/{file}")));
    }
    let inputs = Inputs::new(0x5eed_0101, &[&sample, &dump], 600);
    let previous = parse_linux(&text(&sample));
    let mut rng = Rng::new(0x5eed_0101);
    // Bound: a snapshot and its metrics are a fixed set of numbers.
    run(
        "procfs/parse_linux+derive",
        &inputs,
        |_| FIXED,
        |input| {
            let now = parse_linux(&text(input));
            let secs = *rng.pick(&SECS);
            let metrics = derive(&now, Some((&previous, secs)), true);
            let back = derive(&previous, Some((&now, secs)), rng.below(2) == 0);
            let samples = metrics.samples(i64::MAX).len() + back.samples(i64::MIN).len();
            debug_len(&now) + debug_len(&metrics) + samples
        },
    );
}

#[test]
fn stat_meminfo_uptime_and_loadavg_survive_hostile_text() {
    let stat = both("stat");
    let inputs = Inputs::new(0x5eed_0102, &refs(&stat), 500);
    run("procfs/parse_stat", &inputs, linear, |input| {
        let parsed = parse_stat(&text(input));
        let totals: Vec<(u64, u64)> = parsed
            .cpu
            .iter()
            .chain(&parsed.cpus)
            .map(|cpu| (cpu.total(), cpu.idle_all()))
            .collect();
        debug_len(&parsed) + totals.len()
    });

    let meminfo = both("meminfo");
    let inputs = Inputs::new(0x5eed_0103, &refs(&meminfo), 500);
    // Bound: `MemInfo` is a fixed set of numbers.
    run(
        "procfs/parse_meminfo",
        &inputs,
        |_| FIXED,
        |input| debug_len(&parse_meminfo(&text(input))),
    );

    let uptime = both("uptime");
    let loadavg = both("loadavg");
    let inputs = Inputs::new(0x5eed_0104, &[&uptime[0], &uptime[1], &loadavg[0]], 500);
    // Bound: both are a fixed set of numbers.
    run(
        "procfs/parse_uptime+parse_loadavg",
        &inputs,
        |_| FIXED,
        |input| {
            let input = text(input);
            debug_len(&parse_uptime(&input)) + debug_len(&parse_loadavg(&input))
        },
    );
}

#[test]
fn diskstats_net_dev_and_pressure_survive_hostile_text_and_rates() {
    let disks = both("diskstats");
    let later = both("diskstats.later");
    let before = parse_diskstats(&text(&disks[0]));
    let inputs = Inputs::new(0x5eed_0105, &[&disks[0], &disks[1], &later[0]], 500);
    let mut rng = Rng::new(0x5eed_0105);
    run(
        "procfs/parse_diskstats+disk_rates",
        &inputs,
        linear,
        |input| {
            let now = parse_diskstats(&text(input));
            let secs = *rng.pick(&SECS);
            let rates = disk_rates(&before, &now, secs);
            let back = disk_rates(&now, &before, secs);
            for rate in rates.iter().chain(&back) {
                assert!(rate.busy_percent.is_none_or(|p| (0.0..=100.0).contains(&p)));
            }
            debug_len(&now) + debug_len(&rates) + debug_len(&back)
        },
    );

    let net = both("net-dev");
    let net_later = both("net-dev.later");
    let inputs = Inputs::new(0x5eed_0106, &[&net[0], &net[1], &net_later[1]], 500);
    run("procfs/parse_net_dev", &inputs, linear, |input| {
        debug_len(&parse_net_dev(&text(input)))
    });

    let pressure: Vec<Vec<u8>> = ["pressure-cpu", "pressure-io", "pressure-memory"]
        .iter()
        .flat_map(|file| both(file))
        .collect();
    let first = parse_pressure(&text(&pressure[0]));
    let inputs = Inputs::new(0x5eed_0107, &refs(&pressure), 500);
    let mut rng = Rng::new(0x5eed_0107);
    // Bound: `Pressure` holds at most two lines of fixed numbers.
    run(
        "procfs/parse_pressure",
        &inputs,
        |_| FIXED,
        |input| {
            let now = parse_pressure(&text(input));
            let secs = *rng.pick(&SECS);
            let stall = |a: &Option<PressureLine>, b: &Option<PressureLine>| match (a, b) {
                (Some(a), Some(b)) => PressureLine::stall_percent(a, b, secs),
                _ => None,
            };
            let some = stall(&first.some, &now.some);
            let full = stall(&now.full, &first.full);
            debug_len(&now) + debug_len(&some) + debug_len(&full)
        },
    );
}

#[test]
fn df_and_process_files_survive_hostile_text() {
    let usage = text(&fixture("scan/usage-ubuntu-24.04-first.txt"));
    let df: String = usage
        .lines()
        .skip_while(|line| *line != "@@DF")
        .skip(1)
        .take_while(|line| !line.starts_with("@@"))
        .map(|line| format!("{line}\n"))
        .collect();
    let inputs = Inputs::new(0x5eed_0108, &[df.as_bytes()], 500);
    run("procfs/parse_df", &inputs, linear, |input| {
        debug_len(&parse_df(&text(input)))
    });

    let processes = process_lines();
    let earlier: Vec<ProcSample> = processes
        .iter()
        .filter_map(|lines| {
            let lines = text(lines);
            let stat = parse_proc_stat(&lines)?;
            Some(ProcSample::new(&stat, parse_vm_rss(&lines)))
        })
        .collect();
    assert!(!earlier.is_empty(), "the fixture has process blocks");
    let inputs = Inputs::new(0x5eed_0109, &refs(&processes), 800);
    let mut rng = Rng::new(0x5eed_0109);
    run(
        "procfs/parse_proc_stat+parse_vm_rss",
        &inputs,
        linear,
        |input| {
            let lines = text(input);
            let stat = parse_proc_stat(&lines);
            let rss = parse_vm_rss(&lines);
            let mut now = earlier.clone();
            if let Some(stat) = &stat {
                now.push(ProcSample::new(stat, rss));
                // The same process seen again, so its ticks are compared.
                now.push(ProcSample {
                    cpu_ticks: u64::MAX,
                    ..ProcSample::new(stat, Some(u64::MAX))
                });
            }
            let secs = *rng.pick(&SECS);
            let clk = *rng.pick(&[0, 1, 100, u64::MAX]);
            let cpu = tree_cpu_percent(&earlier, &now, secs, clk);
            debug_len(&stat) + debug_len(&rss) + debug_len(&cpu) + debug_len(&tree_rss(&now))
        },
    );
}
