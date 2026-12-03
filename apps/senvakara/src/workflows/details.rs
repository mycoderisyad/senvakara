//! What a node's detail probes found, as the inspector's Live blocks and the card's one extra
//! line (ADR-038, WF-PROD-33). The backend parsed the `SV_DETAIL` lines into [`NodeDetail`]s;
//! this only words and caps them: Service, Ports, Containers, Database and Resources, each a few
//! rows of a label and a value, at most 50 rows a block with "and N more". Pure, so every rule
//! is unit-tested without a window. The root-only kinds (firewall rules, log lines) are in
//! `root`.

mod root;

pub use root::{log_lines, rules};

use std::collections::BTreeMap;

use senvakara_app::workflow::detail_offered;
use senvakara_app::workflow::Module;
use senvakara_app::{DetailKind, NodeDetail, NodeState};

use super::system::memory_text;

/// Rows one block shows before it says how many more there are.
pub const MAX_ROWS: usize = 50;

type Fields = BTreeMap<String, String>;

/// One row of a Live block. `tone` is "" for a plain value, else the shape of a state word
/// ("live", "idle", "busy", "attention"), so a state is a word plus a shape.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    pub label: String,
    pub value: String,
    /// A muted second line under the value.
    pub detail: String,
    pub tone: &'static str,
    /// The value is a number, a port or a path: drawn in the monospace face.
    pub mono: bool,
    pub label_mono: bool,
}

/// One titled block of rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub heading: &'static str,
    pub rows: Vec<Row>,
    /// Rows left out past [`MAX_ROWS`].
    pub more: usize,
}

impl Block {
    /// "and 3 more", or "" when nothing was left out.
    pub fn more_text(&self) -> String {
        match self.more {
            0 => String::new(),
            n => format!("and {n} more"),
        }
    }
}

/// The card's extra line: the backend's summary of the details, only while the node is Running
/// or Degraded and no run of the workflow is going (the run's own words own the card then).
pub fn card_summary(state: NodeState, summary: Option<&str>, run_active: bool) -> String {
    let shown = matches!(state, NodeState::Running | NodeState::Degraded) && !run_active;
    match summary.map(str::trim) {
        Some(text) if shown => text.to_string(),
        _ => String::new(),
    }
}

/// The root-only reads a node offers, as (kind, button label), each once in the module's order.
/// Never fetched by themselves: the user presses the button.
pub fn root_buttons(offered: &[DetailKind]) -> Vec<(DetailKind, &'static str)> {
    let mut out: Vec<(DetailKind, &'static str)> = Vec::new();
    for kind in offered {
        let label = match kind {
            DetailKind::Fw => "Show firewall rules",
            DetailKind::Journal => "Show recent log lines",
            _ => continue,
        };
        if !out.iter().any(|(k, _)| k == kind) {
            out.push((*kind, label));
        }
    }
    out
}

/// The root-only buttons of `module`'s nodes.
pub fn module_buttons(module: &Module) -> Vec<(DetailKind, &'static str)> {
    root_buttons(&detail_offered(module))
}

/// "Checked 14:05" in local time, from milliseconds since the Unix epoch.
pub fn checked_text(at_ms: u64) -> String {
    clock_in(at_ms, &chrono::Local)
        .map(|clock| format!("Checked {clock}"))
        .unwrap_or_default()
}

fn clock_in<Tz: chrono::TimeZone>(at_ms: u64, zone: &Tz) -> Option<String>
where
    Tz::Offset: std::fmt::Display,
{
    let time = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(i64::try_from(at_ms).ok()?)?;
    Some(time.with_timezone(zone).format("%H:%M").to_string())
}

/// The Live blocks of `details`, in the order Service, Ports, Containers, Database, Resources;
/// a kind with nothing to say has no block, and the root-only kinds have none here.
pub fn blocks(details: &[NodeDetail]) -> Vec<Block> {
    let of = |kind: DetailKind| -> Vec<&Fields> {
        details
            .iter()
            .filter(|d| d.kind == kind)
            .flat_map(|d| &d.rows)
            .collect()
    };
    // Compose services print their containers as service rows; a unit prints `unit`.
    let service = of(DetailKind::Service);
    let units: Vec<&Fields> = service
        .iter()
        .copied()
        .filter(|r| r.contains_key("unit"))
        .collect();
    let mut boxes: Vec<&Fields> = of(DetailKind::Container);
    boxes.extend(
        service
            .iter()
            .copied()
            .filter(|r| r.contains_key("container")),
    );
    let docker = service
        .iter()
        .copied()
        .chain(of(DetailKind::Container))
        .find_map(|r| r.get("docker").map(String::as_str));
    [
        block("Service", service_rows(&units)),
        block("Ports", port_rows(&of(DetailKind::Ports))),
        block("Containers", container_rows(&boxes, docker)),
        block("Database", db_rows(&of(DetailKind::Db))),
        block("Resources", res_rows(&of(DetailKind::Res))),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn block(heading: &'static str, mut rows: Vec<Row>) -> Option<Block> {
    if rows.is_empty() {
        return None;
    }
    let more = rows.len().saturating_sub(MAX_ROWS);
    rows.truncate(MAX_ROWS);
    Some(Block {
        heading,
        rows,
        more,
    })
}

fn get<'a>(row: &'a Fields, key: &str) -> &'a str {
    row.get(key).map_or("", String::as_str)
}

fn upper_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// "3.8 GiB", "512 MiB" or "700 KiB" from kibibytes.
pub fn size_text(kib: u64) -> String {
    if kib >= 1024 {
        memory_text(kib / 1024)
    } else {
        format!("{kib} KiB")
    }
}

fn plain(label: &str, value: String, mono: bool) -> Row {
    Row {
        label: label.into(),
        value,
        mono,
        ..Row::default()
    }
}

/// (tone, word) of a systemd unit's active state.
fn unit_state(active: &str) -> (&'static str, String) {
    match active {
        "active" => ("live", "Running".into()),
        "activating" => ("busy", "Starting".into()),
        "deactivating" => ("busy", "Stopping".into()),
        "reloading" => ("busy", "Reloading".into()),
        "failed" => ("attention", "Failed".into()),
        "inactive" => ("attention", "Stopped".into()),
        "" => ("idle", "Unknown".into()),
        other => ("idle", upper_first(other)),
    }
}

fn service_rows(units: &[&Fields]) -> Vec<Row> {
    let mut out = Vec::new();
    for row in units {
        let suffix = if units.len() > 1 {
            format!(" ({})", get(row, "unit"))
        } else {
            String::new()
        };
        let (tone, word) = unit_state(get(row, "active"));
        let sub = get(row, "sub");
        let value = if sub.is_empty() || sub.eq_ignore_ascii_case(&word) {
            word
        } else {
            format!("{word} ({sub})")
        };
        out.push(Row {
            label: format!("State{suffix}"),
            value,
            tone,
            ..Row::default()
        });
        if !get(row, "since").is_empty() {
            out.push(plain(
                &format!("Since{suffix}"),
                get(row, "since").into(),
                true,
            ));
        }
        // systemd answers with a huge number or text when it does not count memory.
        if let Some(bytes) = get(row, "memory")
            .parse::<u64>()
            .ok()
            .filter(|b| *b < 1 << 50)
        {
            out.push(plain(
                &format!("Memory{suffix}"),
                size_text(bytes / 1024),
                true,
            ));
        }
        if get(row, "restarts").parse::<u64>().is_ok() {
            out.push(plain(
                &format!("Restarts{suffix}"),
                get(row, "restarts").into(),
                true,
            ));
        }
    }
    out
}

fn port_rows(rows: &[&Fields]) -> Vec<Row> {
    let mut found: Vec<(u32, Row)> = rows
        .iter()
        .filter_map(|row| {
            let port: u32 = get(row, "port").parse().ok()?;
            let proto = get(row, "proto");
            let (tone, word) = match get(row, "listening") {
                "yes" => ("live", "Listening"),
                "no" => ("idle", "Not listening"),
                _ => ("idle", "Unknown"),
            };
            let addr = get(row, "addr");
            Some((
                port,
                Row {
                    label: if proto.is_empty() {
                        port.to_string()
                    } else {
                        format!("{port}/{proto}")
                    },
                    value: word.into(),
                    detail: if addr == "*" {
                        String::new()
                    } else {
                        addr.into()
                    },
                    tone,
                    mono: false,
                    label_mono: true,
                },
            ))
        })
        .collect();
    found.sort_by(|a, b| (a.0, &a.1.label).cmp(&(b.0, &b.1.label)));
    found.into_iter().map(|(_, row)| row).collect()
}

fn container_rows(rows: &[&Fields], docker: Option<&str>) -> Vec<Row> {
    let mut out: Vec<Row> = rows
        .iter()
        .filter_map(|row| {
            let name = [get(row, "name"), get(row, "container")]
                .into_iter()
                .find(|n| !n.is_empty())?;
            let (tone, word) = match get(row, "state") {
                "running" => ("live", "Running".to_string()),
                "restarting" => ("busy", "Restarting".to_string()),
                "exited" | "dead" => ("attention", upper_first(get(row, "state"))),
                "" => ("idle", "Unknown".to_string()),
                other => ("idle", upper_first(other)),
            };
            let mut parts: Vec<String> = Vec::new();
            if !get(row, "health").is_empty() {
                parts.push(format!("Health: {}", get(row, "health")));
            }
            if !get(row, "ports").is_empty() {
                parts.push(get(row, "ports").into());
            }
            Some(Row {
                label: name.into(),
                value: word,
                detail: parts.join(" · "),
                tone,
                mono: false,
                label_mono: true,
            })
        })
        .collect();
    if out.is_empty() {
        let note = match docker {
            Some("missing") => Some("Not installed"),
            Some("no access") => Some("This user cannot read containers"),
            _ => None,
        };
        if let Some(note) = note {
            out.push(Row {
                label: "Docker".into(),
                value: note.into(),
                tone: "idle",
                ..Row::default()
            });
        }
    }
    out
}

fn db_rows(rows: &[&Fields]) -> Vec<Row> {
    let Some(row) = rows.first() else {
        return Vec::new();
    };
    let (tone, word) = match (get(row, "ready"), get(row, "auth")) {
        ("yes", "required") => ("live", "Answers and asks for a password"),
        ("yes", _) => ("live", "Accepting connections"),
        ("rejecting", _) => ("attention", "Rejecting connections"),
        ("no", _) => ("attention", "Not answering"),
        _ => ("idle", "Unknown"),
    };
    let mut out = vec![Row {
        label: "Answer".into(),
        value: word.into(),
        tone,
        ..Row::default()
    }];
    let engine = match get(row, "engine") {
        "postgresql" => "PostgreSQL",
        "mariadb" => "MariaDB",
        "redis" => "Redis",
        "valkey" => "Valkey",
        _ => "",
    };
    let version = get(row, "version");
    if !version.is_empty() {
        let value = if engine.is_empty() {
            version.to_string()
        } else {
            format!("{engine} {version}")
        };
        out.push(plain("Version", value, true));
    }
    out
}

fn res_rows(rows: &[&Fields]) -> Vec<Row> {
    let mut out = Vec::new();
    for row in rows {
        if !get(row, "path").is_empty() {
            if let Ok(free) = get(row, "path_free_kb").parse::<u64>() {
                out.push(plain(
                    "App folder",
                    format!("{} free at {}", size_text(free), get(row, "path")),
                    true,
                ));
            }
            continue;
        }
        if !get(row, "load1").is_empty() {
            let load = ["load1", "load5", "load15"]
                .iter()
                .map(|k| get(row, k))
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            let cpus = get(row, "cpus");
            out.push(Row {
                detail: match cpus {
                    "" => String::new(),
                    "1" => "1 CPU".into(),
                    n => format!("{n} CPUs"),
                },
                ..plain("Load", load, true)
            });
        }
        for (label, total, free) in [
            ("Memory", "mem_total_kb", "mem_avail_kb"),
            ("Disk", "disk_total_kb", "disk_free_kb"),
        ] {
            let total = get(row, total).parse::<u64>().ok();
            let free = get(row, free).parse::<u64>().ok();
            match (free, total) {
                (Some(free), Some(total)) => out.push(plain(
                    label,
                    format!("{} free of {}", size_text(free), size_text(total)),
                    true,
                )),
                (None, Some(total)) => {
                    out.push(plain(label, format!("{} in total", size_text(total)), true));
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
