//! Running systemd services and the rule that tells the base system from
//! an app.
//!
//! The rule decides only what a scan pre-ticks; every running service is
//! proposed and the user sees all of them. A service is part of the base
//! system when its name is on a fixed list of the operating system's own
//! services and of the container engines (whose containers are proposed on
//! their own). The place of the unit file is a hint, not the rule: nginx,
//! PostgreSQL and Redis ship their units under `/usr/lib/systemd/system`
//! like `cron` does, while a unit under `/etc/systemd/system` was written
//! on this host and is pre-ticked whatever its name.

use std::collections::HashMap;

use crate::logquery::valid_unit_name;

/// Base services by their exact name without `.service`.
const BASE_EXACT: &[&str] = &[
    "accounts-daemon",
    "anacron",
    "apparmor",
    "atd",
    "auditd",
    "avahi-daemon",
    "bluetooth",
    "chronyd",
    "colord",
    "containerd",
    "cron",
    "crond",
    "cups",
    "dbus",
    "dbus-broker",
    "docker",
    "fail2ban",
    "firewalld",
    "fwupd",
    "gdm",
    "gssproxy",
    "haveged",
    "irqbalance",
    "iscsid",
    "kdump",
    "lightdm",
    "ModemManager",
    "multipathd",
    "NetworkManager",
    "networkd-dispatcher",
    "nscd",
    "ntp",
    "ntpd",
    "packagekit",
    "plymouth",
    "podman",
    "polkit",
    "power-profiles-daemon",
    "qemu-guest-agent",
    "rngd",
    "rpcbind",
    "rsyslog",
    "rtkit-daemon",
    "sddm",
    "smartd",
    "snapd",
    "sshd",
    "ssh",
    "sssd",
    "switcheroo-control",
    "syslog-ng",
    "thermald",
    "tuned",
    "udisks2",
    "ufw",
    "unattended-upgrades",
    "upower",
    "vmtoolsd",
    "waagent",
    "walinuxagent",
    "wpa_supplicant",
];

/// Families of base services by the start of their name.
const BASE_FAMILIES: &[&str] = &[
    "abrt-",
    "amazon-",
    "apt-",
    "cloud-",
    "dnf-",
    "getty@",
    "google-",
    "lvm2-",
    "nfs-",
    "open-vm-",
    "serial-getty@",
    "snap.",
    "systemd-",
    "user-runtime-dir@",
    "user@",
];

/// True when `unit` belongs to the base system by the rule of this module.
pub fn is_base_unit(unit: &str) -> bool {
    let stem = unit.strip_suffix(".service").unwrap_or(unit);
    BASE_EXACT.contains(&stem) || BASE_FAMILIES.iter().any(|family| stem.starts_with(family))
}

/// One running service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RunningUnit {
    pub name: String,
    pub description: String,
}

/// Lines of `systemctl list-units --plain --no-legend`: unit, load state,
/// active state, sub state, description. Lines whose unit name is not a
/// valid one, or that are not running, are skipped.
pub(super) fn parse_units(lines: &[&str]) -> Vec<RunningUnit> {
    lines
        .iter()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?;
            let (_load, _active, sub) = (fields.next()?, fields.next()?, fields.next()?);
            if sub != "running" || !valid_unit_name(name) || !name.ends_with(".service") {
                return None;
            }
            let description: String = fields.collect::<Vec<_>>().join(" ");
            Some(RunningUnit {
                name: name.to_string(),
                description: description.chars().take(120).collect(),
            })
        })
        .collect()
}

/// `Id=` and `FragmentPath=` pairs of `systemctl show`, by unit name.
pub(super) fn parse_fragments(lines: &[&str]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut id: Option<&str> = None;
    for line in lines {
        if let Some(name) = line.strip_prefix("Id=") {
            id = Some(name.trim());
        } else if let Some(path) = line.strip_prefix("FragmentPath=") {
            if let Some(name) = id.take() {
                let path = path.trim();
                if !path.is_empty() {
                    out.insert(name.to_string(), path.to_string());
                }
            }
        }
    }
    out
}

/// True when the unit file was written on this host rather than shipped
/// by a package.
pub(super) fn written_here(fragment: &str) -> bool {
    fragment.starts_with("/etc/systemd/system/")
        || fragment.starts_with("/usr/local/lib/systemd/system/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_and_the_container_engine_are_base_and_apps_are_not() {
        for unit in [
            "ssh.service",
            "systemd-journald.service",
            "getty@tty1.service",
            "user@0.service",
            "docker.service",
            "cron.service",
            "unattended-upgrades.service",
        ] {
            assert!(is_base_unit(unit), "{unit}");
        }
        for unit in [
            "nginx.service",
            "postgresql@16-main.service",
            "redis-server.service",
            "cronicle.service",
            "billing.service",
            "dockerd-exporter.service",
        ] {
            assert!(!is_base_unit(unit), "{unit}");
        }
    }

    #[test]
    fn running_units_are_read_and_odd_lines_skipped() {
        let units = parse_units(&[
            "nginx.service   loaded active running A high performance web server",
            "x.service loaded active exited Done",
            "bad;name.service loaded active running Evil",
            "short line",
            "",
        ]);
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].name, "nginx.service");
        assert_eq!(units[0].description, "A high performance web server");
    }

    #[test]
    fn fragments_pair_each_id_with_its_path() {
        let map = parse_fragments(&[
            "Id=a.service",
            "FragmentPath=/etc/systemd/system/a.service",
            "",
            "Id=b.service",
            "FragmentPath=",
            "FragmentPath=/stray",
        ]);
        assert_eq!(map.len(), 1);
        assert!(written_here(&map["a.service"]));
        assert!(!written_here("/usr/lib/systemd/system/nginx.service"));
    }
}
