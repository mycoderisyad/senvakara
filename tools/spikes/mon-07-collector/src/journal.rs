//! Follows the journal through a `journalctl --output=json --follow` child that
//! resumes from a saved cursor, and counts entries per (unit, priority). No line
//! is stored. The child's cost is measured separately by `selfcost`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub type Counts = HashMap<(String, u8), u64>;

pub struct Journal {
    pub counts: Arc<Mutex<Counts>>,
    pub pid: Arc<AtomicU32>,
}

/// Value of a flat JSON string field, no unescaping beyond what unit names need.
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\":\"");
    let i = line.find(&pat)? + pat.len();
    let rest = &line[i..];
    let j = rest.find('"')?;
    Some(&rest[..j])
}

pub fn parse_line(line: &str) -> Option<(String, u8)> {
    let prio = field(line, "PRIORITY").and_then(|p| p.parse::<u8>().ok()).unwrap_or(6);
    let unit = field(line, "_SYSTEMD_UNIT")
        .or_else(|| field(line, "SYSLOG_IDENTIFIER"))
        .unwrap_or("other");
    Some((unit.to_string(), prio.min(7)))
}

impl Journal {
    pub fn start(cursor_file: String) -> Journal {
        let counts: Arc<Mutex<Counts>> = Arc::new(Mutex::new(HashMap::new()));
        let pid = Arc::new(AtomicU32::new(0));
        let (c2, p2) = (counts.clone(), pid.clone());
        std::thread::Builder::new()
            .name("journal".into())
            .stack_size(256 * 1024)
            .spawn(move || loop {
                let child = Command::new("journalctl")
                    .args(["--output=json", "--follow", "--no-pager", "--output-fields=_SYSTEMD_UNIT,SYSLOG_IDENTIFIER,PRIORITY"])
                    .arg(format!("--cursor-file={cursor_file}"))
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .stdin(Stdio::null())
                    .spawn();
                match child {
                    Ok(mut ch) => {
                        p2.store(ch.id(), Ordering::Relaxed);
                        if let Some(out) = ch.stdout.take() {
                            let mut rd = BufReader::new(out);
                            let mut line = String::new();
                            loop {
                                line.clear();
                                match rd.read_line(&mut line) {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {
                                        if let Some(k) = parse_line(&line) {
                                            *c2.lock().unwrap().entry(k).or_insert(0) += 1;
                                        }
                                    }
                                }
                            }
                        }
                        let _ = ch.wait();
                        p2.store(0, Ordering::Relaxed);
                    }
                    Err(_) => {}
                }
                std::thread::sleep(Duration::from_secs(10));
            })
            .expect("spawn journal thread");
        Journal { counts, pid }
    }

    pub fn drain(&self) -> Counts {
        std::mem::take(&mut *self.counts.lock().unwrap())
    }
}
