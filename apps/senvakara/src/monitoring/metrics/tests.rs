use super::*;

fn component(id: &str, app: &str, kind: &str, host: Option<&str>) -> ComponentRecord {
    ComponentRecord {
        id: id.into(),
        app_id: app.into(),
        name: id.into(),
        kind: kind.into(),
        host_id: host.map(str::to_string),
        locator: id.into(),
        sources: Vec::new(),
        confirmed: true,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

fn all() -> Vec<ComponentRecord> {
    vec![
        component("web", "shop", "service.container", Some("h1")),
        component("site", "shop", "web_server_site", Some("h1")),
        component("db", "shop", "service.systemd", Some("h2")),
        component("api", "blog", "service.systemd", Some("h1")),
        component("pages", "shop", "provider_deployment", None),
    ]
}

#[test]
fn only_the_apps_services_on_a_host_have_charts() {
    let components = all();
    let ids: Vec<&str> = charted(&components, "shop")
        .iter()
        .map(|component| component.id.as_str())
        .collect();
    assert_eq!(ids, ["web", "db"]);
}

#[test]
fn the_first_component_is_shown_until_another_is_picked_and_again_when_it_is_gone() {
    let components = all();
    let charted = charted(&components, "shop");
    assert_eq!(shown(&charted, "").map(|c| c.id.as_str()), Some("web"));
    assert_eq!(shown(&charted, "db").map(|c| c.id.as_str()), Some("db"));
    assert_eq!(
        shown(&charted, "removed").map(|c| c.id.as_str()),
        Some("web")
    );
    assert!(shown(&[], "db").is_none());
}

#[test]
fn the_memory_limit_is_the_threshold_line_of_the_memory_chart() {
    assert_eq!(memory_spec(None).threshold, None);
    assert_eq!(
        memory_spec(Some(536_870_912)).threshold,
        Some(536_870_912.0)
    );
    assert_eq!(memory_spec(None).unit, Unit::Bytes);
}

#[test]
fn every_chart_says_why_it_is_empty_and_what_history_needs() {
    let mut all = specs().to_vec();
    all.push(memory_spec(None));
    assert_eq!(all.len(), 4);
    for spec in all {
        assert!(
            spec.empty.ends_with("History needs the agent."),
            "{}",
            spec.title
        );
    }
}

#[test]
fn presets_beyond_the_live_window_are_locked_until_the_host_keeps_history() {
    let (above, reason) = preset_lock(&Reach::Unavailable("No agent on web-01".into()));
    assert_eq!((above, reason.as_str()), (3_600, "No agent on web-01."));
    let longer: Vec<&str> = super::super::chart::PRESETS
        .iter()
        .filter(|(seconds, _)| *seconds > i64::from(above))
        .map(|(_, label)| *label)
        .collect();
    assert_eq!(longer, ["6 h", "24 h", "7 d", "30 d"]);
    assert_eq!(preset_lock(&Reach::Unknown).0, 3_600);
    assert!(!preset_lock(&Reach::Unknown).1.is_empty());
    assert_eq!(preset_lock(&Reach::Available), (0, String::new()));
}

#[test]
fn a_pan_goes_back_as_far_as_the_agent_keeps_or_to_the_first_live_sample() {
    let now = 1_000 * 86_400_000;
    assert_eq!(
        oldest_ms(&Reach::Available, now, Some(now - 5_000)),
        Some(now - 180 * 86_400_000)
    );
    assert_eq!(
        oldest_ms(&Reach::Unknown, now, Some(now - 5_000)),
        Some(now - 5_000)
    );
    assert_eq!(oldest_ms(&Reach::Unavailable("x".into()), now, None), None);
}

#[test]
fn the_note_states_the_window_the_interval_and_what_history_needs() {
    assert_eq!(
        note(5),
        "These charts hold the last 60 minutes, read every 5 s while Monitoring is open, \
         and are forgotten when you leave. History needs the agent."
    );
    assert!(note(0).starts_with("These charts hold the last 60 minutes while"));
}

#[test]
fn a_chart_line_carries_the_read_interval_so_a_missed_read_is_a_gap() {
    use senvakara_app::monitoring::{ComponentUse, UseState};
    let mut rings = Rings::default();
    let latest = ComponentUse {
        component_id: "web".into(),
        host_id: "h1".into(),
        state: UseState::Measured,
        reason: None,
        cpu_percent: Some(3.0),
        memory_bytes: None,
        memory_limit: None,
        pids: None,
        read_bytes_per_sec: Some(10.0),
        write_bytes_per_sec: Some(20.0),
        approximate: false,
    };
    rings.push("web", super::super::ring::Sample::of(1_000, &latest));
    let disk = lines(
        &rings,
        "web",
        &[(Signal::DiskRead, "Read"), (Signal::DiskWrite, "Write")],
        5_000,
        &History::default(),
    );
    assert_eq!(disk.len(), 2);
    assert_eq!((disk[0].label.as_str(), disk[0].colour), ("Read", 0));
    assert_eq!((disk[1].label.as_str(), disk[1].colour), ("Write", 1));
    assert_eq!(disk[1].points, [(1_000, 20.0)]);
    assert_eq!(disk[0].interval_ms, 5_000);
}
