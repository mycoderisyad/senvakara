//! The scheduler against a fake collector, with tokio's clock paused: the
//! interval, nothing while off screen, leaving stops every read, back-off,
//! the concurrency cap, a host that would need a password, and the one
//! read per host shared by its watches.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

const UNIT_OK: &str = "@@USE 1\n@@CLK 100\n@@UPTIME 100\n@@MOUNTS\n\
    cgroup2 /sys/fs/cgroup cgroup2 rw 0 0\n@@HOST\n\
    @@C 0\n@@F memory.current\n1048576\n@@F memory.stat\ninactive_file 0\n\
    @@F pids.current\n3\n@@END\n";

#[derive(Default)]
struct Shared {
    plans: Mutex<HashMap<WatchScope, Vec<HostPlan>>>,
    needs_user: Mutex<HashSet<String>>,
    failing: Mutex<HashSet<String>>,
    hold: Mutex<bool>,
    /// Host and start time of every read that began.
    reads: Mutex<Vec<(String, Instant)>>,
    active: AtomicUsize,
    max_active: AtomicUsize,
}

struct Fake(Arc<Shared>);

/// Counts a read as active until its future is dropped (done or aborted).
struct Active(Arc<Shared>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Collector for Fake {
    fn plan(&self, scope: &WatchScope) -> Vec<HostPlan> {
        self.0
            .plans
            .lock()
            .unwrap()
            .get(scope)
            .cloned()
            .unwrap_or_default()
    }

    fn access(&self, host_id: &str) -> Access {
        if self.0.needs_user.lock().unwrap().contains(host_id) {
            Access::NeedsUser("No saved password".into())
        } else {
            Access::Ready
        }
    }

    fn read(&self, host_id: &str, _script: String, _cancel: watch::Receiver<bool>) -> ReadFuture {
        let shared = self.0.clone();
        let host = host_id.to_string();
        Box::pin(async move {
            shared
                .reads
                .lock()
                .unwrap()
                .push((host.clone(), Instant::now()));
            let now = shared.active.fetch_add(1, Ordering::SeqCst) + 1;
            shared.max_active.fetch_max(now, Ordering::SeqCst);
            let _active = Active(shared.clone());
            if *shared.hold.lock().unwrap() {
                std::future::pending::<()>().await;
            }
            if shared.failing.lock().unwrap().contains(&host) {
                return Err(ReadError::Failed("connection refused".into()));
            }
            Ok(UNIT_OK.to_string())
        })
    }
}

fn plan(host: &str, component: &str) -> HostPlan {
    HostPlan {
        host_id: host.into(),
        components: vec![(component.into(), Locator::Unit("app.service".into()))],
    }
}

fn app(id: &str) -> WatchScope {
    WatchScope::App { app_id: id.into() }
}

fn setup(budget: Budget, plans: Vec<(WatchScope, Vec<HostPlan>)>) -> (Arc<Scheduler>, Arc<Shared>) {
    let shared = Arc::new(Shared::default());
    shared.plans.lock().unwrap().extend(plans);
    let scheduler = Scheduler::new(Handle::current(), Arc::new(Fake(shared.clone())), budget);
    (scheduler, shared)
}

type Events = Arc<Mutex<Vec<LiveEvent>>>;

fn collecting(keep: bool) -> (Sink<LiveEvent>, Events) {
    let events: Events = Arc::default();
    let into = events.clone();
    let sink: Sink<LiveEvent> = Arc::new(move |event| {
        into.lock().unwrap().push(event);
        keep
    });
    (sink, events)
}

/// Read start times of `host`, in whole seconds since `start`.
fn times(shared: &Shared, host: &str, start: Instant) -> Vec<u64> {
    shared
        .reads
        .lock()
        .unwrap()
        .iter()
        .filter(|(seen, _)| seen == host)
        .map(|(_, at)| at.duration_since(start).as_secs())
        .collect()
}

async fn wait(secs: f64) {
    tokio::time::sleep(Duration::from_secs_f64(secs)).await;
}

#[tokio::test(start_paused = true)]
async fn a_watched_host_is_read_once_per_interval() {
    let (scheduler, shared) = setup(Budget::default(), vec![(app("a"), vec![plan("h1", "c1")])]);
    let (sink, events) = collecting(true);
    let start = Instant::now();
    scheduler.set_visible(true);
    scheduler.watch(app("a"), sink);
    wait(12.5).await;
    assert_eq!(times(&shared, "h1", start), [0, 5, 10]);
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 3);
    let LiveEvent::Read { components, .. } = &events[1] else {
        panic!("{:?}", events[1]);
    };
    assert_eq!(components[0].component_id, "c1");
    assert_eq!(components[0].memory_bytes, Some(1_048_576));
}

#[tokio::test(start_paused = true)]
async fn nothing_is_read_while_the_section_is_not_on_screen() {
    let (scheduler, shared) = setup(Budget::default(), vec![(app("a"), vec![plan("h1", "c1")])]);
    let (sink, _) = collecting(true);
    scheduler.watch(app("a"), sink);
    wait(30.0).await;
    assert!(
        shared.reads.lock().unwrap().is_empty(),
        "watched but not visible"
    );

    scheduler.set_visible(true);
    wait(1.0).await;
    assert_eq!(shared.reads.lock().unwrap().len(), 1);

    scheduler.set_visible(false);
    wait(60.0).await;
    assert_eq!(
        shared.reads.lock().unwrap().len(),
        1,
        "no read after leaving"
    );
}

#[tokio::test(start_paused = true)]
async fn leaving_the_section_stops_every_read_in_flight_at_once() {
    let hosts = vec![plan("h1", "c1"), plan("h2", "c2"), plan("h3", "c3")];
    let (scheduler, shared) = setup(Budget::default(), vec![(WatchScope::AllApps, hosts)]);
    *shared.hold.lock().unwrap() = true;
    let (sink, _) = collecting(true);
    scheduler.set_visible(true);
    scheduler.watch(WatchScope::AllApps, sink);
    wait(1.0).await;
    assert_eq!(shared.active.load(Ordering::SeqCst), 3);

    scheduler.set_visible(false);
    wait(0.001).await;
    assert_eq!(
        shared.active.load(Ordering::SeqCst),
        0,
        "well within one interval"
    );
    wait(60.0).await;
    assert_eq!(shared.reads.lock().unwrap().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_failing_host_backs_off_and_says_when_it_retries() {
    let budget = Budget {
        max_backoff: Duration::from_secs(40),
        ..Budget::default()
    };
    let (scheduler, shared) = setup(budget, vec![(app("a"), vec![plan("h1", "c1")])]);
    shared.failing.lock().unwrap().insert("h1".into());
    let (sink, events) = collecting(true);
    let start = Instant::now();
    scheduler.set_visible(true);
    scheduler.watch(app("a"), sink);
    wait(100.0).await;
    // 5 s doubled per failure (10, 20, 40), then capped at 40 s.
    assert_eq!(times(&shared, "h1", start), [0, 10, 30, 70]);
    let retries: Vec<u64> = events
        .lock()
        .unwrap()
        .iter()
        .map(|event| match event {
            LiveEvent::Failed { retry_in_secs, .. } => *retry_in_secs,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(retries, [10, 20, 40, 40]);

    // A read that works again resets the wait.
    shared.failing.lock().unwrap().clear();
    wait(43.0).await;
    let after: Vec<u64> = times(&shared, "h1", start).into_iter().skip(4).collect();
    assert_eq!(after, [110, 115, 120, 125, 130, 135, 140]);
}

#[tokio::test(start_paused = true)]
async fn no_more_reads_run_at_once_than_the_budget_allows() {
    let budget = Budget {
        max_concurrent: 2,
        ..Budget::default()
    };
    let hosts = (1..=5)
        .map(|n| plan(&format!("h{n}"), &format!("c{n}")))
        .collect();
    let (scheduler, shared) = setup(budget, vec![(WatchScope::AllApps, hosts)]);
    *shared.hold.lock().unwrap() = true;
    let (sink, _) = collecting(true);
    scheduler.set_visible(true);
    scheduler.watch(WatchScope::AllApps, sink);
    // Within the read timeout (20 s): the first two still hold.
    wait(15.0).await;
    assert_eq!(shared.active.load(Ordering::SeqCst), 2);
    assert_eq!(shared.max_active.load(Ordering::SeqCst), 2);
    assert_eq!(
        shared.reads.lock().unwrap().len(),
        2,
        "the others wait their turn"
    );
}

#[tokio::test(start_paused = true)]
async fn a_read_that_hangs_past_the_timeout_fails_and_is_dropped() {
    let (scheduler, shared) = setup(Budget::default(), vec![(app("a"), vec![plan("h1", "c1")])]);
    *shared.hold.lock().unwrap() = true;
    let (sink, events) = collecting(true);
    scheduler.set_visible(true);
    scheduler.watch(app("a"), sink);
    wait(21.0).await;
    assert_eq!(shared.active.load(Ordering::SeqCst), 0);
    let events = events.lock().unwrap();
    assert!(matches!(
        &events[..],
        [LiveEvent::Failed { reason, retry_in_secs: 10, .. }] if reason.contains("in time")
    ));
}

#[tokio::test(start_paused = true)]
async fn a_host_that_needs_a_password_is_skipped_and_never_prompted() {
    let hosts = vec![plan("h1", "c1"), plan("h2", "c2")];
    let (scheduler, shared) = setup(Budget::default(), vec![(WatchScope::AllApps, hosts)]);
    shared.needs_user.lock().unwrap().insert("h2".into());
    let (sink, events) = collecting(true);
    let start = Instant::now();
    scheduler.set_visible(true);
    scheduler.watch(WatchScope::AllApps, sink);
    wait(12.0).await;
    assert_eq!(times(&shared, "h1", start), [0, 5, 10]);
    assert!(times(&shared, "h2", start).is_empty(), "never read");
    let events = events.lock().unwrap();
    let skipped: Vec<&LiveEvent> = events
        .iter()
        .filter(|e| matches!(e, LiveEvent::Skipped { .. }))
        .collect();
    assert!(!skipped.is_empty());
    for event in skipped {
        let LiveEvent::Skipped {
            host_id, prompted, ..
        } = event
        else {
            unreachable!()
        };
        assert_eq!(host_id, "h2");
        assert!(!prompted);
    }
    let note = scheduler.latest(|l| l.notes.get("h2").cloned());
    assert_eq!(note.as_deref(), Some("No saved password"));
}

#[tokio::test(start_paused = true)]
async fn a_gone_viewer_ends_its_watch_and_the_reads() {
    let (scheduler, shared) = setup(Budget::default(), vec![(app("a"), vec![plan("h1", "c1")])]);
    let (sink, _) = collecting(false);
    scheduler.set_visible(true);
    scheduler.watch(app("a"), sink);
    wait(30.0).await;
    assert_eq!(shared.reads.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn two_watches_on_one_host_share_one_read_and_see_their_own_components() {
    let (scheduler, shared) = setup(
        Budget::default(),
        vec![
            (app("a"), vec![plan("h1", "c1")]),
            (app("b"), vec![plan("h1", "c2")]),
        ],
    );
    let (sink_a, events_a) = collecting(true);
    let (sink_b, events_b) = collecting(true);
    let start = Instant::now();
    scheduler.set_visible(true);
    scheduler.watch(app("a"), sink_a);
    scheduler.watch(app("b"), sink_b);
    wait(7.0).await;
    assert_eq!(times(&shared, "h1", start), [0, 5]);
    for (events, own) in [(events_a, "c1"), (events_b, "c2")] {
        for event in events.lock().unwrap().iter() {
            let LiveEvent::Read { components, .. } = event else {
                panic!("{event:?}");
            };
            let ids: Vec<&str> = components.iter().map(|c| c.component_id.as_str()).collect();
            assert_eq!(ids, [own]);
        }
    }
}

#[test]
fn the_backoff_doubles_and_stops_at_the_cap() {
    let budget = Budget::default();
    let secs: Vec<u64> = (1..=8).map(|n| backoff(&budget, n).as_secs()).collect();
    assert_eq!(secs, [10, 20, 40, 80, 160, 300, 300, 300]);
    assert_eq!(backoff(&budget, u32::MAX), Duration::from_secs(300));
}

#[test]
fn a_budget_below_the_floor_is_raised() {
    let budget = Budget {
        interval: Duration::from_millis(10),
        max_concurrent: 0,
        max_backoff: Duration::ZERO,
        read_timeout: Duration::ZERO,
    }
    .clamped();
    assert_eq!(budget.interval, MIN_INTERVAL);
    assert_eq!(budget.max_concurrent, 1);
    assert_eq!(budget.max_backoff, MIN_INTERVAL);
}

#[test]
fn the_scheduler_is_the_only_timer_of_the_section() {
    let others = [
        ("monitoring.rs", include_str!("../../monitoring.rs")),
        ("api.rs", include_str!("../api.rs")),
        ("collect.rs", include_str!("../collect.rs")),
        ("live.rs", include_str!("../live.rs")),
        ("views.rs", include_str!("../views.rs")),
    ];
    for (name, text) in others {
        for timer in ["sleep(", "interval(", "interval_at(", "Timer"] {
            assert!(!text.contains(timer), "{name} has a timer: {timer}");
        }
    }
}
