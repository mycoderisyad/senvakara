//! One collection pass over /proc, statvfs and cgroup v2 files. Counters become
//! per-tick deltas, everything is an integer. Linux only.

use std::collections::HashMap;
use std::fs;

const CG: &str = "/sys/fs/cgroup";

pub struct Collector {
    prev: HashMap<String, (u64, u64)>, // name -> (last value, generation)
    gen: u64,
}

pub type Out = Vec<(String, i64)>;

impl Collector {
    pub fn new() -> Self {
        Collector { prev: HashMap::new(), gen: 0 }
    }

    fn ctr(&mut self, out: &mut Out, name: String, cur: u64) {
        let gen = self.gen;
        match self.prev.insert(name.clone(), (cur, gen)) {
            Some((p, _)) => out.push((name, if cur >= p { cur - p } else { cur } as i64)),
            None => {} // first sight: no delta yet
        }
    }

    pub fn collect(&mut self, out: &mut Out) {
        self.gen += 1;
        self.proc_stat(out);
        self.meminfo(out);
        self.loadavg(out);
        self.diskstats(out);
        self.netdev(out);
        self.pressure(out);
        self.filesystems(out);
        self.cgroups(out);
        let g = self.gen;
        self.prev.retain(|_, v| v.1 == g);
    }

    fn proc_stat(&mut self, out: &mut Out) {
        let Ok(t) = fs::read_to_string("/proc/stat") else { return };
        let Some(l) = t.lines().next() else { return };
        const N: [&str; 8] = ["user", "nice", "system", "idle", "iowait", "irq", "softirq", "steal"];
        for (i, v) in l.split_whitespace().skip(1).take(8).enumerate() {
            if let Ok(v) = v.parse::<u64>() {
                self.ctr(out, format!("cpu.{}", N[i]), v);
            }
        }
    }

    fn meminfo(&mut self, out: &mut Out) {
        let Ok(t) = fs::read_to_string("/proc/meminfo") else { return };
        for l in t.lines() {
            let Some((k, rest)) = l.split_once(':') else { continue };
            let name = match k {
                "MemTotal" => "mem.total_kb",
                "MemAvailable" => "mem.avail_kb",
                "MemFree" => "mem.free_kb",
                "Buffers" => "mem.buffers_kb",
                "Cached" => "mem.cached_kb",
                "SwapTotal" => "mem.swap_total_kb",
                "SwapFree" => "mem.swap_free_kb",
                "Dirty" => "mem.dirty_kb",
                _ => continue,
            };
            if let Some(v) = rest.split_whitespace().next().and_then(|x| x.parse::<i64>().ok()) {
                out.push((name.to_string(), v));
            }
        }
    }

    fn loadavg(&mut self, out: &mut Out) {
        let Ok(t) = fs::read_to_string("/proc/loadavg") else { return };
        for (i, v) in t.split_whitespace().take(3).enumerate() {
            if let Ok(f) = v.parse::<f64>() {
                out.push((format!("load.{}", ["1", "5", "15"][i]), (f * 100.0).round() as i64));
            }
        }
    }

    fn diskstats(&mut self, out: &mut Out) {
        let Ok(t) = fs::read_to_string("/proc/diskstats") else { return };
        for l in t.lines() {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 14 {
                continue;
            }
            let n = f[2];
            if ["loop", "ram", "zram", "fd", "sr"].iter().any(|p| n.starts_with(p)) {
                continue;
            }
            // whole devices only (a partition has no /sys/block/<name>)
            if !std::path::Path::new(&format!("/sys/block/{n}")).exists() {
                continue;
            }
            for (label, idx) in [("reads", 3), ("rsect", 5), ("writes", 7), ("wsect", 9), ("io_ms", 12), ("wio_ms", 13)] {
                if let Ok(v) = f[idx].parse::<u64>() {
                    self.ctr(out, format!("disk.{n}.{label}"), v);
                }
            }
        }
    }

    fn netdev(&mut self, out: &mut Out) {
        let Ok(t) = fs::read_to_string("/proc/net/dev") else { return };
        for l in t.lines().skip(2) {
            let Some((iface, rest)) = l.split_once(':') else { continue };
            let iface = iface.trim();
            if iface == "lo" {
                continue;
            }
            let f: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if f.len() < 12 {
                continue;
            }
            self.ctr(out, format!("net.{iface}.rx_bytes"), f[0]);
            self.ctr(out, format!("net.{iface}.rx_pkts"), f[1]);
            self.ctr(out, format!("net.{iface}.rx_errdrop"), f[2] + f[3]);
            self.ctr(out, format!("net.{iface}.tx_bytes"), f[8]);
            self.ctr(out, format!("net.{iface}.tx_pkts"), f[9]);
            self.ctr(out, format!("net.{iface}.tx_errdrop"), f[10] + f[11]);
        }
    }

    fn pressure(&mut self, out: &mut Out) {
        for res in ["cpu", "memory", "io"] {
            let Ok(t) = fs::read_to_string(format!("/proc/pressure/{res}")) else { continue };
            for l in t.lines() {
                let mut it = l.split_whitespace();
                let kind = it.next().unwrap_or("");
                if kind != "some" && kind != "full" {
                    continue;
                }
                if res == "cpu" && kind == "full" {
                    continue;
                }
                for kv in it {
                    if let Some(v) = kv.strip_prefix("avg10=") {
                        if let Ok(f) = v.parse::<f64>() {
                            out.push((format!("psi.{res}.{kind}"), (f * 100.0).round() as i64));
                        }
                    }
                }
            }
        }
    }

    fn filesystems(&mut self, out: &mut Out) {
        let Ok(t) = fs::read_to_string("/proc/mounts") else { return };
        let mut seen: Vec<String> = Vec::new();
        for l in t.lines() {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 3 {
                continue;
            }
            if !["ext4", "ext3", "xfs", "btrfs", "vfat", "zfs", "f2fs", "exfat", "ntfs", "ntfs3"].contains(&f[2]) {
                continue;
            }
            if seen.iter().any(|d| d == f[0]) {
                continue; // bind mounts of the same device
            }
            seen.push(f[0].to_string());
            let mp = f[1].replace("\\040", " ");
            let Ok(c) = std::ffi::CString::new(mp.clone()) else { continue };
            let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
                continue;
            }
            let bs = s.f_frsize as u64;
            out.push((format!("fs.{mp}.total"), (s.f_blocks as u64 * bs) as i64));
            out.push((format!("fs.{mp}.avail"), (s.f_bavail as u64 * bs) as i64));
            out.push((format!("fs.{mp}.inodes_avail"), s.f_favail as i64));
        }
    }

    fn cg_unit(&mut self, out: &mut Out, dir: &str, label: &str) {
        if let Ok(t) = fs::read_to_string(format!("{dir}/cpu.stat")) {
            if let Some(v) = t.lines().next().and_then(|l| l.strip_prefix("usage_usec ")).and_then(|v| v.trim().parse::<u64>().ok()) {
                self.ctr(out, format!("cg.{label}.cpu_usec"), v);
            }
        }
        if let Ok(t) = fs::read_to_string(format!("{dir}/memory.current")) {
            if let Ok(v) = t.trim().parse::<i64>() {
                out.push((format!("cg.{label}.mem"), v));
            }
        }
        if let Ok(t) = fs::read_to_string(format!("{dir}/io.stat")) {
            let (mut r, mut w) = (0u64, 0u64);
            for l in t.lines() {
                for kv in l.split_whitespace() {
                    if let Some(v) = kv.strip_prefix("rbytes=") {
                        r += v.parse::<u64>().unwrap_or(0);
                    } else if let Some(v) = kv.strip_prefix("wbytes=") {
                        w += v.parse::<u64>().unwrap_or(0);
                    }
                }
            }
            self.ctr(out, format!("cg.{label}.io_r"), r);
            self.ctr(out, format!("cg.{label}.io_w"), w);
        }
        if let Ok(t) = fs::read_to_string(format!("{dir}/pids.current")) {
            if let Ok(v) = t.trim().parse::<i64>() {
                out.push((format!("cg.{label}.pids"), v));
            }
        }
    }

    fn cgroups(&mut self, out: &mut Out) {
        // systemd driver: services and docker-<id>.scope under system.slice
        if let Ok(rd) = fs::read_dir(format!("{CG}/system.slice")) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let label = if name.ends_with(".service") {
                    name.clone()
                } else if let Some(id) = name.strip_prefix("docker-").and_then(|x| x.strip_suffix(".scope")) {
                    format!("docker:{}", &id[..id.len().min(12)])
                } else {
                    continue;
                };
                let dir = format!("{CG}/system.slice/{name}");
                self.cg_unit(out, &dir, &label);
            }
        }
        // cgroupfs driver: /docker/<id>
        if let Ok(rd) = fs::read_dir(format!("{CG}/docker")) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.path().is_dir() {
                    let dir = format!("{CG}/docker/{name}");
                    self.cg_unit(out, &dir, &format!("docker:{}", &name[..name.len().min(12)]));
                }
            }
        }
    }
}
