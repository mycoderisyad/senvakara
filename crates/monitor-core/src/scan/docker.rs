//! What the scan learned about Docker: the `docker ps` list when the SSH
//! user may use Docker, and the container ids of the cgroup tree, which
//! any user can read (MON-SPIKE-03).

use crate::cgroup::{classify, CgroupKind};
use crate::logquery::valid_container_name;

use super::locator::is_full_id;
use super::sections::marker;

/// A running container from `docker ps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Container {
    /// Full id, 64 lowercase hex digits.
    pub id: String,
    pub name: String,
    pub image: String,
    /// The Compose project and service, when the container has the labels.
    pub project: Option<String>,
    pub service: Option<String>,
}

/// The result of `docker ps` as the SSH user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DockerView {
    Listed(Vec<Container>),
    /// The user may not use Docker's socket.
    Denied,
    /// The CLI is there but the daemon did not answer.
    NotRunning,
    /// No `docker` command.
    Absent,
    /// Another failure, or output that was cut.
    Failed,
}

/// Longest image reference kept.
const MAX_IMAGE_LEN: usize = 200;

fn container(line: &str) -> Option<Container> {
    let fields: Vec<&str> = line.split('|').collect();
    let [id, name, image, _state, project, service] = fields.as_slice() else {
        return None;
    };
    if !is_full_id(id) || !valid_container_name(name) {
        return None;
    }
    let label = |text: &str| valid_container_name(text).then(|| text.to_string());
    Some(Container {
        id: id.to_string(),
        name: name.to_string(),
        image: image.chars().take(MAX_IMAGE_LEN).collect(),
        project: label(project),
        service: label(service),
    })
}

/// Parses the `DOCKER` section. Lines that are not a container are
/// ignored; the exit status and the error text decide the rest.
pub(super) fn parse_docker(lines: &[&str]) -> DockerView {
    if lines.iter().any(|line| marker(line, "ABSENT").is_some()) {
        return DockerView::Absent;
    }
    let Some(code) = lines.iter().find_map(|line| marker(line, "EXIT")) else {
        return DockerView::Failed;
    };
    if code == "0" {
        return DockerView::Listed(lines.iter().filter_map(|line| container(line)).collect());
    }
    let text = lines.join("\n").to_ascii_lowercase();
    if text.contains("permission denied") {
        DockerView::Denied
    } else if text.contains("cannot connect") || text.contains("is the docker daemon running") {
        DockerView::NotRunning
    } else {
        DockerView::Failed
    }
}

/// Full container ids of the `CGROUPS` section, in order, once each.
pub(super) fn cgroup_containers(lines: &[&str]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for line in lines {
        if let CgroupKind::Container { id } = classify(line) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "91b3571aeb12d0d098c3e1c10db0f10828591115d6d035043154715a91b69a21";

    #[test]
    fn containers_with_and_without_compose_labels_are_read() {
        let listed = format!("{ID}|shop-web-1|nginx:alpine|running|shop|web");
        let plain = format!("{ID}|lonely|redis|running||");
        let DockerView::Listed(found) = parse_docker(&[&listed, &plain, "junk", "@@EXIT 0"]) else {
            panic!("not listed");
        };
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].project.as_deref(), Some("shop"));
        assert_eq!(found[1].project, None);
    }

    #[test]
    fn a_refused_socket_a_dead_daemon_and_no_docker_are_told_apart() {
        let denied = parse_docker(&[
            "permission denied while trying to connect to the docker API at unix:///var/run/docker.sock",
            "@@EXIT 1",
        ]);
        assert_eq!(denied, DockerView::Denied);
        let dead = parse_docker(&[
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
            "@@EXIT 1",
        ]);
        assert_eq!(dead, DockerView::NotRunning);
        assert_eq!(parse_docker(&["@@ABSENT"]), DockerView::Absent);
        assert_eq!(parse_docker(&["half a line"]), DockerView::Failed);
    }

    #[test]
    fn container_ids_come_from_both_cgroup_drivers_once() {
        let systemd = format!("/sys/fs/cgroup/system.slice/docker-{ID}.scope/");
        let cgroupfs = format!("/sys/fs/cgroup/docker/{ID}/");
        let ids = cgroup_containers(&[
            &systemd,
            &cgroupfs,
            "/sys/fs/cgroup/system.slice/nginx.service/",
        ]);
        assert_eq!(ids, [ID]);
    }
}
