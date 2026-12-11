//! Listening sockets from `ss -H -tulnp`, and the cgroup of each process
//! behind one.
//!
//! `ss` names the process behind a socket only for the SSH user's own
//! processes unless it runs as root (MON-SPIKE-03: other users' needed
//! `CAP_DAC_READ_SEARCH` and `CAP_SYS_PTRACE` together), so an owner is
//! often missing and the port is then reported without one.

use std::collections::HashMap;

/// A process that holds a listening socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Owner {
    pub comm: String,
    pub pid: u32,
}

/// One listening socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Listener {
    pub tcp: bool,
    /// Address and port as `ss` prints them, such as `0.0.0.0:80`.
    pub local: String,
    pub port: u16,
    pub owners: Vec<Owner>,
}

impl Listener {
    /// True for the stub resolver of systemd-resolved (127.0.0.53 and
    /// 127.0.0.54), which every Ubuntu host has and nobody deploys.
    pub fn is_resolver_stub(&self) -> bool {
        self.port == 53
            && (self.local.starts_with("127.0.0.53") || self.local.starts_with("127.0.0.54"))
    }
}

/// The owners in a `users:(("nginx",pid=7113,fd=5),...)` field.
fn owners(text: &str) -> Vec<Owner> {
    let mut out: Vec<Owner> = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("((\"").or_else(|| rest.find(",(\"")) {
        rest = &rest[start + 3..];
        let Some(end) = rest.find("\",pid=") else {
            break;
        };
        let comm = rest[..end].chars().take(32).collect::<String>();
        rest = &rest[end + 6..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(pid) = digits.parse() {
            if !out.iter().any(|owner| owner.pid == pid) {
                out.push(Owner { comm, pid });
            }
        }
    }
    out
}

fn listener(line: &str) -> Option<Listener> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let [netid, _state, _recv, _send, local, _peer, rest @ ..] = fields.as_slice() else {
        return None;
    };
    let tcp = match *netid {
        "tcp" => true,
        "udp" => false,
        _ => return None,
    };
    let (_, port) = local.rsplit_once(':')?;
    Some(Listener {
        tcp,
        local: local.to_string(),
        port: port.parse().ok()?,
        owners: owners(&rest.join(" ")),
    })
}

/// Parses the `LISTEN` section.
pub(super) fn parse_listeners(lines: &[&str]) -> Vec<Listener> {
    lines.iter().filter_map(|line| listener(line)).collect()
}

/// Parses the `PIDS` section: `<pid> 0::<cgroup path>` per line, or the
/// `<n>:name=systemd:<path>` line of a cgroup v1 host, where systemd keeps
/// the same unit paths.
pub(super) fn parse_pid_cgroups(lines: &[&str]) -> HashMap<u32, String> {
    lines
        .iter()
        .filter_map(|line| {
            let (pid, rest) = line.split_once(' ')?;
            let rest = rest.trim();
            let path = match rest.strip_prefix("0::") {
                Some(path) => path,
                None => rest.split_once(":name=systemd:")?.1,
            };
            path.starts_with('/')
                .then(|| Some((pid.parse().ok()?, path.to_string())))?
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sockets_with_and_without_owners_are_read() {
        let found = parse_listeners(&[
            "tcp LISTEN 0 511 0.0.0.0:80 0.0.0.0:* users:((\"nginx\",pid=7113,fd=5),(\"nginx\",pid=7110,fd=5))",
            "tcp LISTEN 0 4096 [::]:22 [::]:* users:((\"sshd\",pid=837,fd=4),(\"systemd\",pid=1,fd=231))",
            "udp UNCONN 0 0 127.0.0.53%lo:53 0.0.0.0:*",
            "tcp LISTEN 0 4096 *:443 *:*",
            "garbage",
            "tcp LISTEN 0 1 nowhere x",
        ]);
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].port, 80);
        assert_eq!(found[0].owners.len(), 2);
        assert_eq!(
            found[0].owners[0],
            Owner {
                comm: "nginx".into(),
                pid: 7113
            }
        );
        assert_eq!(found[1].owners[1].pid, 1);
        assert!(!found[2].tcp && found[2].owners.is_empty());
        assert!(found[2].is_resolver_stub());
        assert_eq!(found[3].local, "*:443");
    }

    #[test]
    fn pid_cgroups_are_paired_and_odd_lines_skipped() {
        let map = parse_pid_cgroups(&[
            "837 0::/system.slice/ssh.service",
            "9 ",
            "x 0::/a",
            "12 4:cpu:/old",
            "13 1:name=systemd:/system.slice/cron.service",
        ]);
        assert_eq!(map.len(), 2);
        assert_eq!(map[&13], "/system.slice/cron.service");
        assert_eq!(map[&837], "/system.slice/ssh.service");
    }
}
