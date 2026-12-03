//! The one line a node card shows for its details: the database's answer,
//! then the containers, the listening ports, the unit's state, the host's
//! resources, the firewall and the journal, whichever comes first.

use super::{DetailKind, NodeDetail};
use std::collections::BTreeMap;

type Row = BTreeMap<String, String>;

/// A short sentence about `details`, or `None` when they say nothing.
pub fn summary(details: &[NodeDetail]) -> Option<String> {
    let rows = |kind: DetailKind| -> Vec<&Row> {
        details
            .iter()
            .filter(|d| d.kind == kind)
            .flat_map(|d| &d.rows)
            .collect()
    };
    let service = rows(DetailKind::Service);
    let mut containers: Vec<&Row> = rows(DetailKind::Container);
    containers.extend(service.iter().filter(|r| r.contains_key("container")));
    let docker = service
        .iter()
        .chain(&rows(DetailKind::Container))
        .find_map(|r| r.get("docker").cloned());
    db(&rows(DetailKind::Db))
        .or_else(|| containers_line(&containers, docker.as_deref()))
        .or_else(|| ports(&rows(DetailKind::Ports)))
        .or_else(|| unit(&service))
        .or_else(|| res(&rows(DetailKind::Res)))
        .or_else(|| fw(&rows(DetailKind::Fw)))
        .or_else(|| {
            let lines = rows(DetailKind::Journal).len();
            (lines > 0).then(|| format!("{lines} recent journal lines"))
        })
}

fn get<'a>(row: &'a Row, key: &str) -> &'a str {
    row.get(key).map_or("", String::as_str)
}

fn db(rows: &[&Row]) -> Option<String> {
    let row = rows.first()?;
    let engine = match get(row, "engine") {
        "postgresql" => "PostgreSQL",
        "mariadb" => "MariaDB",
        "redis" => "Redis",
        "valkey" => "Valkey",
        _ => "The database",
    };
    let version = get(row, "version");
    let name = if version.is_empty() {
        engine.to_string()
    } else {
        format!("{engine} {version}")
    };
    let state = match (get(row, "ready"), get(row, "auth")) {
        ("yes", "required") => "answers and asks for a password",
        ("yes", _) => "accepting connections",
        ("rejecting", _) => "rejecting connections",
        ("no", _) => "not answering",
        _ => "state unknown",
    };
    Some(format!("{name} {state}"))
}

fn containers_line(rows: &[&Row], docker: Option<&str>) -> Option<String> {
    if rows.is_empty() {
        return match docker? {
            "no access" => Some("containers not readable without Docker access".into()),
            "missing" => Some("Docker is not installed".into()),
            _ => None,
        };
    }
    let running = rows.iter().filter(|r| get(r, "state") == "running").count();
    let noun = if rows.len() == 1 {
        "container"
    } else {
        "containers"
    };
    let mut line = format!("{running} of {} {noun} running", rows.len());
    let sick = rows
        .iter()
        .filter(|r| get(r, "health") == "unhealthy")
        .count();
    if sick > 0 {
        line.push_str(&format!(", {sick} unhealthy"));
    }
    Some(line)
}

fn ports(rows: &[&Row]) -> Option<String> {
    let list = |want: &str| -> Vec<u32> {
        let mut out: Vec<u32> = rows
            .iter()
            .filter(|r| get(r, "listening") == want)
            .filter_map(|r| get(r, "port").parse().ok())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    };
    let join = |ports: &[u32]| {
        ports
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (on, off) = (list("yes"), list("no"));
    match (on.is_empty(), off.is_empty()) {
        (false, true) => Some(format!("listening on {}", join(&on))),
        (false, false) => Some(format!(
            "listening on {}; nothing on {}",
            join(&on),
            join(&off)
        )),
        (true, false) => Some(format!("nothing listening on {}", join(&off))),
        (true, true) => None,
    }
}

fn unit(rows: &[&Row]) -> Option<String> {
    let row = rows.iter().find(|r| r.contains_key("active"))?;
    let mut line = match get(row, "sub") {
        "" => get(row, "active").to_string(),
        sub => format!("{} ({sub})", get(row, "active")),
    };
    if let Ok(n) = get(row, "restarts").parse::<u32>() {
        if n > 0 {
            line.push_str(&format!(", restarted {n} times"));
        }
    }
    Some(line)
}

/// A size in KiB as people read it: `512 MiB`, `3.8 GiB`, `20 GiB`.
fn size(kib: u64) -> String {
    let gib = kib as f64 / (1024.0 * 1024.0);
    if gib < 1.0 {
        format!("{} MiB", kib / 1024)
    } else if gib < 10.0 {
        format!("{gib:.1} GiB")
    } else {
        format!("{gib:.0} GiB")
    }
}

fn res(rows: &[&Row]) -> Option<String> {
    let row = rows
        .iter()
        .find(|r| r.contains_key("load1") || r.contains_key("mem_total_kb"))?;
    let num = |key: &str| get(row, key).parse::<u64>().ok();
    let mut parts = Vec::new();
    if let Some(load) = row.get("load1") {
        parts.push(format!("load {load}"));
    }
    if let (Some(avail), Some(total)) = (num("mem_avail_kb"), num("mem_total_kb")) {
        parts.push(format!("{} of {} memory free", size(avail), size(total)));
    }
    if let Some(free) = num("disk_free_kb") {
        parts.push(format!("{} disk free", size(free)));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn fw(rows: &[&Row]) -> Option<String> {
    let row = rows.first()?;
    Some(match get(row, "tool") {
        "ufw" => {
            let rules = rows
                .iter()
                .filter(|r| get(r, "line").starts_with('['))
                .count();
            format!("ufw active, {rules} rules")
        }
        "firewalld" => {
            let zones: Vec<&str> = rows.iter().map(|r| get(r, "zone")).collect();
            format!("firewalld active in {}", zones.join(", "))
        }
        _ => "no active firewall".to_string(),
    })
}
