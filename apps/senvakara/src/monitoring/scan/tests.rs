//! Tests of the scan's view model: what is ticked, what an app already has and what the scan
//! could not see.

use super::*;

fn found(kind: &str, name: &str, preselected: bool, already_in: &[(&str, &str)]) -> Found {
    Found {
        kind: kind.into(),
        name: name.into(),
        locator: format!("{name}.locator"),
        why: format!("{name} is running"),
        note: None,
        preselected,
        already_in: already_in
            .iter()
            .map(|(id, name)| (id.to_string(), name.to_string()))
            .collect(),
    }
}

fn scan(found: Vec<Found>) -> Scan {
    Scan::of("shop", "h1", found, true, true, &[])
}

#[test]
fn what_the_scan_preselected_is_ticked_and_the_base_system_is_not() {
    let scan = scan(vec![
        found("service.systemd", "nginx", true, &[]),
        found("service.systemd", "cron", false, &[]),
    ]);
    let ticked: Vec<bool> = scan.items.iter().map(|item| item.ticked).collect();
    assert_eq!(ticked, [true, false]);
    assert_eq!(scan.picked(), 1);
}

#[test]
fn a_proposal_the_open_app_already_has_is_neither_ticked_nor_tickable() {
    let mut scan = scan(vec![found(
        "service.container",
        "shop-web-1",
        true,
        &[("shop", "Shop")],
    )]);
    assert!(!scan.items[0].ticked && !scan.items[0].enabled);
    assert_eq!(already(&scan.items[0], "shop"), "Already in this app");
    scan.toggle(0, true);
    assert_eq!(scan.picked(), 0, "it cannot be added twice");
    assert!(scan.picks().is_empty());
}

#[test]
fn a_proposal_in_another_app_names_that_app_and_can_still_be_added() {
    let scan = scan(vec![found(
        "service.systemd",
        "postgresql",
        true,
        &[("blog", "Blog"), ("wiki", "Wiki")],
    )]);
    assert!(scan.items[0].ticked && scan.items[0].enabled);
    assert_eq!(already(&scan.items[0], "shop"), "Already in Blog, Wiki");
    assert_eq!(
        already(&scan.items[0], "blog"),
        "Already in Wiki",
        "never the open app"
    );
    let fresh = found("service.systemd", "redis", true, &[]);
    assert_eq!(scan_already_of(fresh), "");
}

fn scan_already_of(found: Found) -> String {
    let scan = scan(vec![found]);
    already(&scan.items[0], "shop")
}

#[test]
fn only_what_is_ticked_is_added_exactly_as_the_scan_gave_it() {
    let mut scan = scan(vec![
        found("service.systemd", "nginx", true, &[]),
        found("service.container", "shop-web-1", false, &[]),
        found("service.systemd", "cron", false, &[]),
    ]);
    scan.toggle(0, false);
    scan.toggle(1, true);
    scan.toggle(9, true);
    assert_eq!(
        scan.picks(),
        [ComponentPick {
            kind: "service.container".into(),
            name: "shop-web-1".into(),
            locator: "shop-web-1.locator".into(),
        }]
    );
}

#[test]
fn proposals_are_grouped_by_kind_and_keep_their_place_in_the_scan() {
    let scan = scan(vec![
        found("service.systemd", "nginx", true, &[]),
        found("web_server_site", "shop.example", true, &[]),
        found("service.container", "shop-web-1", true, &[]),
        found("service.systemd", "postgresql", true, &[]),
        found("service.process", "node", false, &[]),
    ]);
    let groups: Vec<(&str, Vec<usize>)> = scan
        .groups()
        .into_iter()
        .map(|(title, items)| (title, items.into_iter().map(|(index, _)| index).collect()))
        .collect();
    assert_eq!(
        groups,
        [
            ("Docker containers", vec![2]),
            ("systemd services", vec![0, 3]),
            ("Bare processes (approximate)", vec![4]),
            ("Web server sites", vec![1]),
        ]
    );
}

#[test]
fn what_the_scan_could_not_see_is_said_in_plain_sentences() {
    let unseen = [
        (
            "Docker containers".to_string(),
            "the SSH user is not in the docker group".to_string(),
        ),
        (
            "Ports of other users".to_string(),
            "run as root to see them.".to_string(),
        ),
    ];
    let scan = Scan::of("shop", "h1", Vec::new(), true, true, &unseen);
    assert_eq!(
        scan.unseen,
        [
            "Docker containers: the SSH user is not in the docker group.",
            "Ports of other users: run as root to see them.",
        ]
    );
    assert!(scan.notices.is_empty());
}

#[test]
fn a_cgroup_v1_host_and_a_cut_scan_are_announced_above_the_list() {
    let scan = Scan::of("shop", "h1", Vec::new(), false, false, &[]);
    assert_eq!(scan.notices.len(), 2);
    assert!(scan.notices[0]
        .starts_with("Per-app resource use is not supported on this host (cgroup v1)."));
    assert!(scan.notices[1].contains("cut short"));
}

#[test]
fn the_line_under_a_proposal_says_why_and_what_to_know() {
    let mut service = found("service.process", "node", false, &[]);
    service.note = Some("Its numbers are approximate".into());
    assert_eq!(
        detail(&service),
        "node is running. Its numbers are approximate."
    );
    // Text from the host is data: one line, cut, never interpreted.
    let mut odd = found("service.systemd", "x", false, &[]);
    odd.why = format!("line one\nline two {}", "y".repeat(400));
    let text = detail(&odd);
    assert!(!text.contains('\n'));
    assert!(text.chars().count() <= 240);
}
