//! What a cgroup path is: a unit, a container, a login session.

use serde::{Deserialize, Serialize};

use crate::model::Subject;

/// The meaning of one cgroup, from its path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum CgroupKind {
    /// The root of the hierarchy.
    Root,
    /// A Docker container: `system.slice/docker-<id>.scope` (systemd
    /// driver, observed) or `docker/<id>` (cgroupfs driver, documented).
    Container { id: String },
    /// A systemd service, such as `system.slice/nginx.service`.
    Service { unit: String },
    /// A logind session, `session-<n>.scope`: one login, no series.
    Session { unit: String },
    /// Another scope (`init.scope`, `run-*.scope`).
    Scope { unit: String },
    /// A slice, such as `user-1000.slice`.
    Slice { unit: String },
    /// Anything else, such as a cgroup a program made itself.
    Other,
}

/// A full Docker id: 64 lowercase hex digits.
fn docker_id(text: &str) -> Option<String> {
    let full = text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    full.then(|| text.to_string())
}

/// Classifies a cgroup path. It may be relative to the hierarchy
/// (`system.slice/ssh.service`), absolute (`/system.slice/ssh.service`, as
/// in `/proc/<pid>/cgroup`) or under the mount (`/sys/fs/cgroup/...`).
/// Only the last component decides, except for `docker/<id>`.
pub fn classify(path: &str) -> CgroupKind {
    let path = path.trim();
    let path = path.strip_prefix("/sys/fs/cgroup").unwrap_or(path);
    let path = path.trim_matches('/');
    if path.is_empty() {
        return CgroupKind::Root;
    }
    let mut parts = path.rsplit('/');
    let last = parts.next().unwrap_or_default();
    if parts.next() == Some("docker") {
        if let Some(id) = docker_id(last) {
            return CgroupKind::Container { id };
        }
    }
    if let Some(id) = last
        .strip_prefix("docker-")
        .and_then(|rest| rest.strip_suffix(".scope"))
        .and_then(docker_id)
    {
        return CgroupKind::Container { id };
    }
    let unit = last.to_string();
    if last.ends_with(".service") {
        CgroupKind::Service { unit }
    } else if last.starts_with("session-") && last.ends_with(".scope") {
        CgroupKind::Session { unit }
    } else if last.ends_with(".scope") {
        CgroupKind::Scope { unit }
    } else if last.ends_with(".slice") {
        CgroupKind::Slice { unit }
    } else {
        CgroupKind::Other
    }
}

impl CgroupKind {
    /// The series subject of this cgroup, or `None` for the root, sessions,
    /// transient units and unknown cgroups (see [`Subject::unit`]).
    pub fn subject(&self) -> Option<Subject> {
        match self {
            Self::Container { id } => Subject::container(id),
            Self::Service { unit } | Self::Scope { unit } | Self::Slice { unit } => {
                Subject::unit(unit)
            }
            Self::Root | Self::Session { .. } | Self::Other => None,
        }
    }
}

/// The cgroup v2 path of a process from its `/proc/<pid>/cgroup`: the
/// `0::<path>` line. `None` on a v1-only host or for unreadable text.
pub fn parse_proc_cgroup(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.trim_end().strip_prefix("0::"))
        .filter(|path| path.starts_with('/'))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "91b3571aeb12d0d098c3e1c10db0f10828591115d6d035043154715a91b69a21";

    #[test]
    fn units_and_containers_are_told_apart() {
        assert_eq!(
            classify("system.slice/ssh.service"),
            CgroupKind::Service {
                unit: "ssh.service".into()
            }
        );
        let container = CgroupKind::Container { id: ID.into() };
        assert_eq!(
            classify(&format!("/system.slice/docker-{ID}.scope")),
            container
        );
        assert_eq!(classify(&format!("/sys/fs/cgroup/docker/{ID}/")), container);
        assert_eq!(
            classify("/user.slice/user-0.slice/session-164.scope"),
            CgroupKind::Session {
                unit: "session-164.scope".into()
            }
        );
        assert_eq!(classify("/"), CgroupKind::Root);
        assert_eq!(classify("/sys/fs/cgroup"), CgroupKind::Root);
        assert_eq!(
            classify("user.slice"),
            CgroupKind::Slice {
                unit: "user.slice".into()
            }
        );
        assert_eq!(classify("docker/not-an-id"), CgroupKind::Other);
        assert_eq!(
            classify("system.slice/docker-abc.scope"),
            CgroupKind::Scope {
                unit: "docker-abc.scope".into()
            }
        );
    }

    #[test]
    fn subjects_follow_the_series_rules() {
        let container = classify(&format!("system.slice/docker-{ID}.scope"));
        assert_eq!(
            container.subject(),
            Some(Subject::Container("91b3571aeb12".into()))
        );
        assert_eq!(
            classify("user.slice/user-0.slice/session-1.scope").subject(),
            None
        );
        assert_eq!(classify("system.slice/run-u7.service").subject(), None);
        assert_eq!(
            classify("system.slice/nginx.service").subject(),
            Some(Subject::Unit("nginx.service".into()))
        );
    }

    #[test]
    fn the_v2_line_of_proc_cgroup_is_found() {
        assert_eq!(
            parse_proc_cgroup("0::/user.slice/user-0.slice/session-164.scope\n").as_deref(),
            Some("/user.slice/user-0.slice/session-164.scope")
        );
        assert_eq!(parse_proc_cgroup("4:cpu,cpuacct:/user.slice\n"), None);
        assert_eq!(parse_proc_cgroup("0::"), None);
        assert_eq!(parse_proc_cgroup(""), None);
    }
}
