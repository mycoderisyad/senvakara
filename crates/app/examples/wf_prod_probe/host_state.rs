//! `guard` mode: what the host's firewall, sshd, SELinux port labels and
//! guard state look like, read through the lifeline, and how two readings
//! differ.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Result};
use senvakara_adapters_ssh::shell_quote;

use crate::lifeline::{Lifeline, DROP_IN, GUARD_ROOT, TABLE};

/// One reading; each section starts with a `@@name` line.
const READ: &str = r#"export LC_ALL=C
zones=$( { firewall-cmd --get-default-zone; firewall-cmd --get-active-zones | awk '/^[^[:space:]]/ { print $1 }'; } 2>/dev/null | sort -u)
for z in $zones; do
  echo "@@runtime $z"; firewall-cmd --zone="$z" --list-all 2>&1
  echo "@@permanent $z"; firewall-cmd --permanent --zone="$z" --list-all 2>&1
done
echo "@@sshd"; sshd -T 2>/dev/null | grep -i '^port '
echo "@@main"; grep -i -E '^[[:space:]#]*port[[:space:]]' /etc/ssh/sshd_config
echo "@@selinux"; if command -v semanage >/dev/null 2>&1; then semanage port -l | awk '$1 == "ssh_port_t"'; else echo "@none"; fi
echo "@@listen"; ss -Hltnp | grep '"sshd"'
echo "@@timers"; systemctl list-timers --all --no-legend 'sv-guard-*.timer' | grep -v 'timers listed'
echo "@@guard"; ls -A @GUARD@ 2>/dev/null
echo "@@dropin"; cat @DROPIN@ 2>/dev/null || echo "@absent"
echo "@@nft"; nft list table inet @TABLE@ >/dev/null 2>&1 && echo present
echo "@@end"
"#;

/// Runtime rich rules of fail2ban's `firewallcmd-rich-rules` bans: they come
/// and go on their own (and a firewalld `--reload` drops them), so they are
/// left out of the comparison and only counted.
fn is_ban(line: &str) -> bool {
    line.starts_with("rule ")
        && line.contains("source address=")
        && (line.contains(" reject") || line.contains(" drop"))
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    /// `firewall-cmd --list-all` per (`runtime`|`permanent`, zone), one
    /// sorted line per entry with the values of `key: a b` lines sorted.
    pub zones: BTreeMap<(String, String), Vec<String>>,
    pub bans: usize,
    /// `sshd -T` port lines.
    pub sshd_ports: Vec<String>,
    /// Port lines (also commented ones) of `/etc/ssh/sshd_config`.
    pub main_ports: Vec<String>,
    /// TCP ports labelled `ssh_port_t`; `None` without semanage.
    pub labels: Option<BTreeSet<u16>>,
    /// Ports sshd listens on.
    pub listen: BTreeSet<u16>,
    pub timers: Vec<String>,
    pub guard_files: Vec<String>,
    pub drop_in: Option<String>,
    pub sabotage: bool,
    pub raw: String,
}

fn section<'a>(sections: &'a BTreeMap<String, String>, name: &str) -> &'a str {
    sections.get(name).map_or("", String::as_str)
}

fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

impl Snapshot {
    pub fn read(life: &Lifeline) -> Result<Snapshot> {
        let script = READ
            .replace("@GUARD@", GUARD_ROOT)
            .replace("@DROPIN@", DROP_IN)
            .replace("@TABLE@", TABLE);
        let raw = life.sh(&script, 120)?.1;
        if !raw.contains("@@end") {
            bail!("the host state could not be read: {}", raw.trim());
        }
        let mut sections: BTreeMap<String, String> = BTreeMap::new();
        let mut name = String::new();
        for line in raw.lines() {
            if let Some(n) = line.strip_prefix("@@") {
                name = n.trim().to_string();
                sections.entry(name.clone()).or_default();
            } else if let Some(text) = sections.get_mut(&name) {
                text.push_str(line);
                text.push('\n');
            }
        }
        let mut snap = Snapshot {
            zones: BTreeMap::new(),
            bans: 0,
            sshd_ports: lines(section(&sections, "sshd")),
            main_ports: lines(section(&sections, "main")),
            labels: None,
            listen: BTreeSet::new(),
            timers: lines(section(&sections, "timers")),
            guard_files: lines(section(&sections, "guard")),
            drop_in: None,
            sabotage: section(&sections, "nft").contains("present"),
            raw: raw.clone(),
        };
        for (key, text) in &sections {
            let Some((mode, zone)) = key.split_once(' ') else {
                continue;
            };
            if mode != "runtime" && mode != "permanent" {
                continue;
            }
            let mut entries = Vec::new();
            for line in lines(text) {
                if mode == "runtime" && is_ban(&line) {
                    snap.bans += 1;
                } else if line.starts_with("rule ") {
                    entries.push(line);
                } else if let Some((k, v)) = line.split_once(':') {
                    let mut values: Vec<&str> = v.split_whitespace().collect();
                    values.sort_unstable();
                    entries.push(format!("{k}: {}", values.join(" ")));
                } else {
                    entries.push(line);
                }
            }
            entries.sort();
            snap.zones
                .insert((mode.to_string(), zone.to_string()), entries);
        }
        let selinux = section(&sections, "selinux");
        if !selinux.contains("@none") {
            let mut set = BTreeSet::new();
            for line in selinux.lines() {
                let fields: Vec<&str> = line.split_whitespace().collect();
                if fields.len() >= 3 && fields[1] == "tcp" {
                    for p in fields[2..].iter().map(|f| f.trim_end_matches(',')) {
                        if let Ok(p) = p.parse() {
                            set.insert(p);
                        }
                    }
                }
            }
            snap.labels = Some(set);
        }
        for line in section(&sections, "listen").lines() {
            let local = line.split_whitespace().nth(3).unwrap_or("");
            if let Some(Ok(p)) = local.rsplit(':').next().map(str::parse) {
                snap.listen.insert(p);
            }
        }
        let drop_in = section(&sections, "dropin").trim_end().to_string();
        if drop_in != "@absent" {
            snap.drop_in = Some(drop_in);
        }
        Ok(snap)
    }

    /// The values of `key:` (`ports`, `services`) in one zone listing.
    pub fn values(&self, mode: &str, zone: &str, key: &str) -> Vec<String> {
        let prefix = format!("{key}:");
        self.zones
            .get(&(mode.to_string(), zone.to_string()))
            .and_then(|entries| entries.iter().find(|e| e.starts_with(&prefix)))
            .map(|e| {
                e[prefix.len()..]
                    .split_whitespace()
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Every (mode, zone) whose listing allows SSH on 22 (service or port).
    pub fn ssh_zones(&self) -> Vec<(String, String)> {
        self.zones
            .keys()
            .filter(|(m, z)| {
                self.values(m, z, "services").iter().any(|s| s == "ssh")
                    || self.values(m, z, "ports").iter().any(|p| p == "22/tcp")
            })
            .cloned()
            .collect()
    }

    /// The (mode, zone) listings that hold `port` (such as `8080/tcp`).
    pub fn zones_with_port(&self, port: &str) -> Vec<String> {
        self.zones
            .keys()
            .filter(|(m, z)| self.values(m, z, "ports").iter().any(|p| p == port))
            .map(|(m, z)| format!("{m} {z}"))
            .collect()
    }

    /// The listing of `--list-all` as read, for printing.
    pub fn print(&self) {
        for line in self.raw.lines() {
            println!("    | {line}");
        }
        if self.bans > 0 {
            println!(
                "    ({} runtime fail2ban ban rule(s) are left out of every comparison)",
                self.bans
            );
        }
    }

    /// How this reading differs from `base`; the sabotage table is checked
    /// on its own and left out here.
    pub fn differences(&self, base: &Snapshot) -> Vec<String> {
        let mut out = Vec::new();
        let keys: BTreeSet<_> = self.zones.keys().chain(base.zones.keys()).collect();
        for key in keys {
            let empty = Vec::new();
            let now = self.zones.get(key).unwrap_or(&empty);
            let was = base.zones.get(key).unwrap_or(&empty);
            for line in was.iter().filter(|l| !now.contains(l)) {
                out.push(format!("firewalld {} {}: was `{line}`", key.0, key.1));
            }
            for line in now.iter().filter(|l| !was.contains(l)) {
                out.push(format!("firewalld {} {}: now `{line}`", key.0, key.1));
            }
        }
        let mut field = |name: &str, now: String, was: String| {
            if now != was {
                out.push(format!("{name}: was [{was}], now [{now}]"));
            }
        };
        field(
            "sshd -T",
            self.sshd_ports.join("; "),
            base.sshd_ports.join("; "),
        );
        field(
            "sshd_config port lines",
            self.main_ports.join("; "),
            base.main_ports.join("; "),
        );
        field(
            "ssh_port_t labels",
            format!("{:?}", self.labels),
            format!("{:?}", base.labels),
        );
        field(
            "sshd listens on",
            format!("{:?}", self.listen),
            format!("{:?}", base.listen),
        );
        field(
            "guard timers",
            self.timers.join("; "),
            base.timers.join("; "),
        );
        field(
            "guard folder",
            self.guard_files.join(" "),
            base.guard_files.join(" "),
        );
        field(
            "drop-in",
            format!("{:?}", self.drop_in),
            format!("{:?}", base.drop_in),
        );
        out
    }

    /// The commands that take away what the probe's own changes left and
    /// `base` did not have: `ports` (as `N/tcp`) in firewalld, runtime and
    /// permanent, and their `ssh_port_t` labels. They are the commands
    /// `rollback.dnf.sh` of both modules runs for what it recorded; a change
    /// that succeeded forgets its record, so the probe names them itself.
    pub fn leftovers(&self, base: &Snapshot, ports: &[u16]) -> Vec<String> {
        let mut cmds = Vec::new();
        for (mode, zone) in self.zones.keys() {
            let was = base.values(mode, zone, "ports");
            for p in self.values(mode, zone, "ports") {
                let ours = ports.iter().any(|n| p == format!("{n}/tcp"));
                if ours && !was.contains(&p) {
                    let permanent = if mode == "permanent" {
                        " --permanent"
                    } else {
                        ""
                    };
                    cmds.push(format!(
                        "firewall-cmd{permanent} --zone={} --remove-port={p}",
                        shell_quote(zone)
                    ));
                }
            }
        }
        if let (Some(now), Some(was)) = (&self.labels, &base.labels) {
            for p in now.difference(was).filter(|p| ports.contains(p)) {
                cmds.push(format!("semanage port -d -t ssh_port_t -p tcp {p}"));
            }
        }
        cmds
    }
}
