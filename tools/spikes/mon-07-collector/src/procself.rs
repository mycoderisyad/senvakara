//! Resident memory and CPU time of a process, from /proc/<pid>.

use std::fs;

#[derive(Default, Clone, Copy)]
pub struct Proc {
    pub rss_kb: i64,
    pub hwm_kb: i64,
    pub cpu_ticks: i64,
    pub wr_bytes: i64,
}

pub fn read(pid: &str) -> Proc {
    let mut p = Proc::default();
    if let Ok(t) = fs::read_to_string(format!("/proc/{pid}/status")) {
        for l in t.lines() {
            if let Some(v) = l.strip_prefix("VmRSS:") {
                p.rss_kb = v.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
            } else if let Some(v) = l.strip_prefix("VmHWM:") {
                p.hwm_kb = v.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
            }
        }
    }
    if let Ok(t) = fs::read_to_string(format!("/proc/{pid}/stat")) {
        if let Some(i) = t.rfind(')') {
            let f: Vec<&str> = t[i + 2..].split_whitespace().collect();
            // after "pid (comm)": state is f[0]; utime = field 14 -> f[11], stime -> f[12]
            let u: i64 = f.get(11).and_then(|x| x.parse().ok()).unwrap_or(0);
            let s: i64 = f.get(12).and_then(|x| x.parse().ok()).unwrap_or(0);
            p.cpu_ticks = u + s;
        }
    }
    if let Ok(t) = fs::read_to_string(format!("/proc/{pid}/io")) {
        for l in t.lines() {
            if let Some(v) = l.strip_prefix("write_bytes:") {
                p.wr_bytes = v.trim().parse().unwrap_or(0);
            }
        }
    }
    p
}
