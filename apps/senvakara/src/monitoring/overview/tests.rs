//! Tests of the Overview's view model: every state of a component and the reason it gives.

use senvakara_app::monitoring::UseState;

use super::*;

fn component(kind: &str, host: Option<&str>) -> ComponentRecord {
    ComponentRecord {
        id: "c1".into(),
        app_id: "shop".into(),
        name: "shop-web-1".into(),
        kind: kind.into(),
        host_id: host.map(str::to_string),
        locator: "shop-web-1".into(),
        sources: Vec::new(),
        confirmed: true,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

fn latest(state: UseState, reason: Option<&str>) -> ComponentUse {
    let measured = state == UseState::Measured;
    ComponentUse {
        component_id: "c1".into(),
        host_id: "h1".into(),
        state,
        reason: reason.map(str::to_string),
        cpu_percent: measured.then_some(12.34),
        memory_bytes: measured.then_some(1_610_612_736),
        memory_limit: None,
        pids: measured.then_some(7),
        read_bytes_per_sec: None,
        write_bytes_per_sec: None,
        approximate: false,
    }
}

fn container_line(latest: Option<&ComponentUse>, host: Option<&HostNote>) -> Line {
    line(
        &component("service.container", Some("h1")),
        Some("web-01"),
        latest,
        host,
    )
}

#[test]
fn a_measured_component_shows_its_numbers_and_no_note() {
    let line = container_line(Some(&latest(UseState::Measured, None)), None);
    assert_eq!(line.reading, Reading::Running);
    assert_eq!(line.kind, "Docker container");
    assert_eq!(line.host, "web-01");
    assert_eq!(line.cpu.text, "12.3 %");
    assert_eq!(line.memory.text, "1.5 GiB");
    assert_eq!(line.pids.text, "7");
    assert!(line.cpu.reason.is_empty());
    assert_eq!(line.note, "");
}

#[test]
fn restarts_are_not_available_until_the_agent_counts_them() {
    let line = container_line(Some(&latest(UseState::Measured, None)), None);
    assert_eq!(line.restarts.value, None);
    assert_eq!(line.restarts.text, "Not available");
    assert_eq!(line.restarts.reason, "needs the agent");
}

#[test]
fn a_recreated_container_says_to_scan_the_host_again() {
    let gone = latest(UseState::Gone, Some("The container is gone"));
    let line = container_line(Some(&gone), None);
    assert_eq!(line.reading, Reading::Gone);
    assert_eq!(line.cpu.text, "Not available");
    assert_eq!(line.cpu.reason, "the component is gone");
    assert_eq!(
        line.note,
        "The container was recreated: scan the host again."
    );
}

#[test]
fn a_unit_that_is_gone_gives_the_hosts_reason_and_the_next_step() {
    let gone = latest(UseState::Gone, Some("Nothing listens on port 8080"));
    let line = line(
        &component("service.process", Some("h1")),
        Some("web-01"),
        Some(&gone),
        None,
    );
    assert_eq!(
        line.note,
        "Nothing listens on port 8080. Scan the host again, or remove this component."
    );
}

#[test]
fn a_cgroup_v1_host_says_resource_use_is_not_supported() {
    let old = latest(UseState::NotSupported, Some("this host runs cgroup v1"));
    let line = container_line(Some(&old), None);
    assert_eq!(line.reading, Reading::NotSupported);
    assert_eq!(
        line.note,
        "Per-app resource use is not supported on this host (cgroup v1)."
    );
    assert_eq!(line.memory.reason, "not supported on this host");
}

#[test]
fn a_refused_read_repeats_what_the_host_said_as_a_sentence() {
    let refused = latest(UseState::Unavailable, Some("Docker refused to list it"));
    let line = container_line(Some(&refused), None);
    assert_eq!(line.reading, Reading::NoAccess);
    assert_eq!(line.note, "Docker refused to list it.");
}

#[test]
fn a_skipped_host_outranks_older_values_and_gives_its_reason() {
    let skipped = HostNote::Skipped("No saved password: connect once and save it".into());
    let line = container_line(Some(&latest(UseState::Measured, None)), Some(&skipped));
    assert_eq!(line.reading, Reading::Skipped);
    assert_eq!(line.cpu.value, None);
    assert_eq!(line.cpu.reason, "the host is not read");
    assert_eq!(line.note, "No saved password: connect once and save it.");
}

#[test]
fn a_host_that_did_not_answer_says_when_it_is_tried_again() {
    let failed = HostNote::Failed {
        reason: "The host did not answer in time".into(),
        retry_in_secs: 20,
    };
    let line = container_line(None, Some(&failed));
    assert_eq!(line.reading, Reading::Unreachable);
    assert_eq!(
        line.note,
        "The host did not answer in time. Trying again in 20 s."
    );
}

#[test]
fn before_the_first_read_a_component_is_waiting_and_shows_no_number() {
    let line = container_line(None, None);
    assert_eq!(line.reading, Reading::Waiting);
    assert_eq!(line.cpu.reason, "waiting for the first read");
    assert_eq!(line.note, "Waiting for the first read of its host.");
}

#[test]
fn a_site_is_not_measured_and_says_so() {
    let line = line(
        &component("web_server_site", Some("h1")),
        Some("web-01"),
        None,
        None,
    );
    assert_eq!(line.reading, Reading::NotMeasured);
    assert_eq!(
        line.note,
        "A web server site has no CPU or memory of its own."
    );
    let project = super::line(&component("error_project", None), None, None, None);
    assert_eq!(
        project.note,
        "An error project has no CPU or memory of its own."
    );
    let hosted = super::line(&component("provider_deployment", None), None, None, None);
    assert_eq!(hosted.host, "Not on a host");
    assert_eq!(hosted.reading, Reading::NotMeasured);
}

#[test]
fn a_bare_process_is_marked_approximate_with_the_explanation() {
    let tree = ComponentUse {
        approximate: true,
        ..latest(UseState::Measured, None)
    };
    let line = line(
        &component("service.process", Some("h1")),
        Some("web-01"),
        Some(&tree),
        None,
    );
    assert!(line.approximate);
    assert!(line.note.starts_with("Approximate: a bare process"));
}

#[test]
fn a_measured_component_without_one_value_says_the_host_did_not_report_it() {
    let partial = ComponentUse {
        pids: None,
        ..latest(UseState::Measured, None)
    };
    let line = container_line(Some(&partial), None);
    assert_eq!(line.pids.text, "Not available");
    assert_eq!(line.pids.reason, "not reported by the host");
    assert_eq!(line.cpu.text, "12.3 %");
}

#[test]
fn a_host_name_is_shown_as_plain_text_and_cut() {
    let long = "h\u{7}".repeat(100);
    let line = line(
        &component("service.systemd", Some("h1")),
        Some(&long),
        None,
        None,
    );
    assert!(line.host.chars().count() <= NAME_CAP);
    assert!(!line.host.chars().any(char::is_control));
    let removed = super::line(&component("service.systemd", Some("h9")), None, None, None);
    assert_eq!(removed.host, "A host that was removed");
}

#[test]
fn the_totals_say_how_many_components_they_cover() {
    let running = container_line(Some(&latest(UseState::Measured, None)), None);
    let waiting = container_line(None, None);
    let site = line(&component("web_server_site", Some("h1")), None, None, None);
    assert_eq!(totals_note(std::slice::from_ref(&running)), "");
    assert_eq!(totals_note(&[running.clone(), site.clone()]), "");
    assert_eq!(
        totals_note(&[running, waiting, site.clone()]),
        "The totals cover 1 of 2 components: the rows below say why the others are missing."
    );
    assert_eq!(
        totals_note(&[site]),
        "No component of this app runs on a host, so there is nothing to add up."
    );
    assert_eq!(totals_note(&[]), "");
}
