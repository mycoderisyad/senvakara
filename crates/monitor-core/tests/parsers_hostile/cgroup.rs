//! Cgroup v2 files, cgroup paths and the cgroup version of a host.

use senvakara_monitor_core::cgroup::{
    classify, detect, detect_from_proc_cgroup, parse_cpu_stat, parse_io_stat, parse_memory_events,
    parse_memory_max, parse_memory_stat, parse_pressure, parse_proc_cgroup, parse_single,
    usage_rates, Usage, FILES,
};

use super::mutate::{debug_len, fixture, linear, mutate, run, text, Inputs, Rng};

/// Output bound of a parser that returns a fixed set of numbers or an
/// enum: its `Debug` text cannot grow with the input.
const FIXED: usize = 4096;

const SCOPES: [&str; 4] = [
    "ubuntu-24.04/docker-scope",
    "ubuntu-24.04/ssh.service",
    "fedora-45/docker-scope",
    "fedora-45/sshd.service",
];

/// The fixtures of `file` in every cgroup directory, with their `.later`
/// reading when there is one.
fn readings(file: &str) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for scope in SCOPES {
        out.push(fixture(&format!("cgroup/{scope}/{file}")));
        let later = format!("cgroup/{scope}/{file}.later");
        if std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(&later)
            .exists()
        {
            out.push(fixture(&later));
        }
    }
    out
}

fn refs(files: &[Vec<u8>]) -> Vec<&[u8]> {
    files.iter().map(Vec::as_slice).collect()
}

#[test]
fn each_cgroup_file_parser_survives_its_hostile_file() {
    let single: Vec<Vec<u8>> = ["memory.current", "pids.current", "memory.max"]
        .iter()
        .flat_map(|file| readings(file))
        .collect();
    let inputs = Inputs::new(0x5eed_0201, &refs(&single), 500);
    // Bound: one number or a limit.
    run(
        "cgroup/parse_single+parse_memory_max",
        &inputs,
        |_| FIXED,
        |input| {
            let input = text(input);
            debug_len(&parse_single(&input)) + debug_len(&parse_memory_max(&input))
        },
    );

    let cpu = readings("cpu.stat");
    let inputs = Inputs::new(0x5eed_0202, &refs(&cpu), 500);
    // Bound: `CpuStat` is a fixed set of numbers.
    run(
        "cgroup/parse_cpu_stat",
        &inputs,
        |_| FIXED,
        |input| debug_len(&parse_cpu_stat(&text(input))),
    );

    let memory = readings("memory.stat");
    let inputs = Inputs::new(0x5eed_0203, &refs(&memory), 400);
    // Bound: `MemoryStat` is a fixed set of numbers.
    run(
        "cgroup/parse_memory_stat",
        &inputs,
        |_| FIXED,
        |input| debug_len(&parse_memory_stat(&text(input))),
    );

    let events = readings("memory.events");
    let inputs = Inputs::new(0x5eed_0204, &refs(&events), 500);
    // Bound: `MemoryEvents` is a fixed set of numbers.
    run(
        "cgroup/parse_memory_events",
        &inputs,
        |_| FIXED,
        |input| debug_len(&parse_memory_events(&text(input))),
    );

    let io = readings("io.stat");
    let inputs = Inputs::new(0x5eed_0205, &refs(&io), 500);
    run("cgroup/parse_io_stat", &inputs, linear, |input| {
        debug_len(&parse_io_stat(&text(input)))
    });

    let pressure: Vec<Vec<u8>> = ["cpu.pressure", "memory.pressure", "io.pressure"]
        .iter()
        .flat_map(|file| readings(file))
        .collect();
    let inputs = Inputs::new(0x5eed_0206, &refs(&pressure), 500);
    // Bound: at most two lines of fixed numbers.
    run(
        "cgroup/parse_pressure",
        &inputs,
        |_| FIXED,
        |input| debug_len(&parse_pressure(&text(input))),
    );
}

/// One cgroup directory as `(file, text)` pairs, `.later` readings when
/// `later` is set.
fn directory(scope: &str, later: bool) -> Vec<(&'static str, String)> {
    FILES
        .iter()
        .map(|file| {
            let name = format!("cgroup/{scope}/{file}");
            let later_name = format!("{name}.later");
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
            let chosen = if later && path.join(&later_name).exists() {
                later_name
            } else {
                name
            };
            (*file, text(&fixture(&chosen)))
        })
        .collect()
}

#[test]
fn usage_from_hostile_directories_and_its_rates_stay_bounded() {
    let mut rng = Rng::new(0x5eed_0207);
    let earlier = directory(SCOPES[0], false);
    let later = directory(SCOPES[0], true);
    let before = Usage::from_files(earlier.iter().map(|(f, t)| (*f, t.as_str())));
    // Each input picks the file it replaces from its first byte, so one
    // mutated file sits among good ones.
    let inputs = Inputs::new(
        0x5eed_0207,
        &[later[0].1.as_bytes(), later[3].1.as_bytes()],
        600,
    );
    run(
        "cgroup/Usage::from_files+usage_rates",
        &inputs,
        linear,
        |input| {
            let slot = input.first().map_or(0, |b| usize::from(*b) % FILES.len());
            let mut files = later.clone();
            files[slot].1 = text(input);
            if rng.below(4) == 0 {
                let other = rng.below(FILES.len());
                files[other].1 = text(&mutate(&mut rng, files[other].1.as_bytes()));
            }
            let now = Usage::from_files(files.iter().map(|(f, t)| (*f, t.as_str())));
            let secs = *rng.pick(&[5.0, 0.0, -5.0, f64::NAN, f64::INFINITY, 1e-300]);
            let rates = usage_rates(&before, &now, secs);
            let back = usage_rates(&now, &before, secs);
            let derived = (
                now.memory_without_cache(),
                now.read_bytes(),
                now.written_bytes(),
            );
            debug_len(&now) + debug_len(&rates) + debug_len(&back) + debug_len(&derived)
        },
    );
}

#[test]
fn cgroup_paths_and_versions_survive_hostile_text() {
    let selves: Vec<Vec<u8>> = [
        "ubuntu-24.04",
        "fedora-45",
        "v1-hand-written",
        "hybrid-hand-written",
    ]
    .iter()
    .map(|host| fixture(&format!("cgroup/{host}/self-cgroup")))
    .collect();
    let paths = [
        b"/system.slice/docker-4d096c777aec5c31013df497d1db05d66ce990948233645d1f71cff36018c31a.scope"
            .to_vec(),
        b"/system.slice/ssh.service".to_vec(),
        b"/docker/4d096c777aec5c31013df497d1db05d66ce990948233645d1f71cff36018c31a".to_vec(),
        b"/user.slice/user-0.slice/session-164.scope".to_vec(),
    ];
    let mut seeds = refs(&selves);
    seeds.extend(paths.iter().map(Vec::as_slice));
    let inputs = Inputs::new(0x5eed_0208, &seeds, 800);
    run(
        "cgroup/parse_proc_cgroup+classify+detect_from_proc_cgroup",
        &inputs,
        linear,
        |input| {
            let input = text(input);
            let path = parse_proc_cgroup(&input);
            let kind = classify(path.as_deref().unwrap_or(&input));
            let subject = kind.subject();
            let version = detect_from_proc_cgroup(&input);
            debug_len(&path) + debug_len(&kind) + debug_len(&subject) + debug_len(&version)
        },
    );

    let mounts: Vec<Vec<u8>> = [
        "ubuntu-24.04",
        "fedora-45",
        "v1-hand-written",
        "hybrid-hand-written",
    ]
    .iter()
    .map(|host| fixture(&format!("cgroup/{host}/mounts")))
    .collect();
    let inputs = Inputs::new(0x5eed_0209, &refs(&mounts), 500);
    // Bound: the version is an enum.
    run(
        "cgroup/detect",
        &inputs,
        |_| FIXED,
        |input| {
            let version = detect(&text(input));
            debug_len(&version) + usize::from(version.is_supported())
        },
    );
}
