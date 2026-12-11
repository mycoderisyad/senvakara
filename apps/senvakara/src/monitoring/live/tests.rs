//! Tests of what the events of a watch leave behind.

use super::super::ring::Signal;
use super::*;

fn latest(component: &str, host: &str, cpu: f64) -> ComponentUse {
    ComponentUse {
        component_id: component.into(),
        host_id: host.into(),
        state: UseState::Measured,
        reason: None,
        cpu_percent: Some(cpu),
        memory_bytes: Some(1_000),
        memory_limit: None,
        pids: Some(2),
        read_bytes_per_sec: None,
        write_bytes_per_sec: None,
        approximate: false,
    }
}

fn metrics() -> Metrics {
    Metrics {
        cpu_percent: Some(12.0),
        cpu_count: 2,
        mem_used: 1,
        mem_total: 2,
        swap_used: 0,
        swap_total: 0,
        disk_used: 1,
        disk_total: 2,
        net_rx_per_sec: None,
        net_tx_per_sec: None,
        uptime_secs: 60.0,
        load1: Some(0.5),
    }
}

fn read(at_ms: i64, host: &str, components: Vec<ComponentUse>) -> Arrival {
    Arrival {
        at_ms,
        host_only: false,
        event: LiveEvent::Read {
            host_id: host.into(),
            metrics: metrics(),
            components,
        },
    }
}

fn component(id: &str, app: &str) -> ComponentRecord {
    ComponentRecord {
        id: id.into(),
        app_id: app.into(),
        name: id.into(),
        kind: "service.systemd".into(),
        host_id: Some("h1".into()),
        locator: format!("{id}.service"),
        sources: Vec::new(),
        confirmed: true,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

#[test]
fn a_read_keeps_the_newest_values_and_adds_a_sample_per_component() {
    let mut live = Live::default();
    live.apply(read(1_000, "h1", vec![latest("c1", "h1", 5.0)]));
    live.apply(read(6_000, "h1", vec![latest("c1", "h1", 7.0)]));
    assert_eq!(live.latest["c1"].cpu_percent, Some(7.0));
    let cpu = live.rings.series("c1", Signal::Cpu, "c1", 0);
    assert_eq!(cpu.points, [(1_000, 5.0), (6_000, 7.0)]);
    assert!(live.metrics.contains_key("h1"));
}

#[test]
fn a_skipped_host_says_why_and_shows_no_stale_values() {
    let mut live = Live::default();
    live.apply(read(1_000, "h1", vec![latest("c1", "h1", 5.0)]));
    live.apply(read(1_000, "h2", vec![latest("c2", "h2", 9.0)]));
    live.apply(Arrival {
        at_ms: 6_000,
        host_only: false,
        event: LiveEvent::Skipped {
            host_id: "h1".into(),
            reason: "No saved password".into(),
            prompted: false,
        },
    });
    assert_eq!(
        live.notes.get("h1"),
        Some(&HostNote::Skipped("No saved password".into()))
    );
    assert!(!live.latest.contains_key("c1"));
    assert!(!live.metrics.contains_key("h1"));
    // The other host is untouched.
    assert!(live.latest.contains_key("c2"));
}

#[test]
fn a_good_read_after_a_failure_clears_the_note() {
    let mut live = Live::default();
    live.apply(Arrival {
        at_ms: 1_000,
        host_only: false,
        event: LiveEvent::Failed {
            host_id: "h1".into(),
            reason: "The host did not answer in time".into(),
            retry_in_secs: 10,
        },
    });
    assert!(matches!(
        live.notes.get("h1"),
        Some(HostNote::Failed {
            retry_in_secs: 10,
            ..
        })
    ));
    live.apply(read(11_000, "h1", vec![latest("c1", "h1", 1.0)]));
    assert!(live.notes.is_empty());
}

#[test]
fn an_event_of_the_hosts_page_brings_metrics_but_no_second_sample() {
    let mut live = Live::default();
    live.apply(read(1_000, "h1", vec![latest("c1", "h1", 5.0)]));
    live.apply(Arrival {
        host_only: true,
        ..read(1_001, "h1", vec![latest("c1", "h1", 5.0)])
    });
    assert_eq!(
        live.rings.series("c1", Signal::Cpu, "c1", 0).points.len(),
        1
    );
    assert!(live.metrics.contains_key("h1"));
}

#[test]
fn the_totals_of_an_app_sum_its_measured_components() {
    let mut live = Live::default();
    let gone = ComponentUse {
        state: UseState::Gone,
        ..latest("c3", "h1", 99.0)
    };
    live.apply(read(
        1_000,
        "h1",
        vec![latest("c1", "h1", 5.0), latest("c2", "h1", 7.5), gone],
    ));
    let components = [
        component("c1", "shop"),
        component("c2", "shop"),
        component("c3", "shop"),
        component("c4", "blog"),
    ];
    live.push_totals(1_000, &components);
    let shop = live.rings.newest(&app_key("shop")).expect("a total");
    assert_eq!(shop.value(Signal::Cpu), Some(12.5));
    assert_eq!(shop.value(Signal::Memory), Some(2_000.0));
    // An app with nothing measured gets a gap, never a zero.
    let blog = live.rings.newest(&app_key("blog")).expect("a sample");
    assert_eq!(blog.value(Signal::Cpu), None);
}

#[test]
fn closing_the_section_forgets_values_notes_and_rings() {
    let mut live = Live::default();
    live.apply(read(1_000, "h1", vec![latest("c1", "h1", 5.0)]));
    live.push_totals(1_000, &[component("c1", "shop")]);
    live.clear();
    assert!(live.latest.is_empty() && live.metrics.is_empty() && live.notes.is_empty());
    assert!(live.rings.newest("c1").is_none());
    assert!(live.rings.newest(&app_key("shop")).is_none());
}

#[test]
fn a_removed_component_takes_its_values_and_its_ring_along() {
    let mut live = Live::default();
    live.apply(read(
        1_000,
        "h1",
        vec![latest("c1", "h1", 5.0), latest("c2", "h1", 6.0)],
    ));
    let kept = [component("c2", "blog")];
    live.push_totals(1_000, &[component("c1", "shop"), component("c2", "blog")]);
    live.keep_only(&kept);
    assert!(!live.latest.contains_key("c1"));
    assert!(live.rings.newest("c1").is_none());
    assert!(live.rings.newest(&app_key("shop")).is_none());
    assert!(live.rings.newest("c2").is_some());
    assert!(live.rings.newest(&app_key("blog")).is_some());
}

#[test]
fn a_sink_of_an_earlier_opening_ends_its_watch() {
    let inbox = Arc::new(Inbox::default());
    // The drain is already "queued", so the sink does not reach for an event loop.
    inbox.dirty.store(true, Ordering::Release);
    let old = sink(&inbox, false);
    let event = || LiveEvent::Skipped {
        host_id: "h1".into(),
        reason: "x".into(),
        prompted: false,
    };
    assert!(old(event()));
    assert_eq!(inbox.arrivals.lock().unwrap().len(), 1);
    inbox.generation.fetch_add(1, Ordering::AcqRel);
    assert!(!old(event()), "the section closed: the watch ends");
    assert_eq!(inbox.arrivals.lock().unwrap().len(), 1);
}
