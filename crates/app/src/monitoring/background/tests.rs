//! The background mode against a fake collector, with tokio's clock
//! paused: when it runs, which apps, the interval and its floor, only what
//! an enabled rule needs, the back-off, a host key that is unknown or
//! changed, provider polls, and Quit.

use std::collections::{HashMap, HashSet};

use senvakara_monitor_core::scan::Locator;
use tokio::time::Instant;

use super::*;
use crate::monitoring::alerts::tests::{host, temp_dir, unit};
use crate::monitoring::alerts::RuleEdit;
use crate::monitoring::scheduler::{Access, HostPlan, ReadError, ReadFuture};
use crate::wfrun::tests::app_in;

const UNIT_OK: &str = "@@USE 1\n@@CLK 100\n@@UPTIME 100\n@@MOUNTS\n\
    cgroup2 /sys/fs/cgroup cgroup2 rw 0 0\n@@HOST\n\
    @@C 0\n@@F memory.current\n1048576\n@@F memory.stat\ninactive_file 0\n\
    @@F pids.current\n3\n@@END\n";

const KEY_CHANGED: &str = "host key rejected: server presented SHA256:new, \
    which does not match the trusted key";
const KEY_UNKNOWN: &str = "Connect once and trust the host key: Monitoring never asks";

#[derive(Default)]
struct Shared {
    plans: Mutex<HashMap<String, Vec<HostPlan>>>,
    unknown_key: Mutex<HashSet<String>>,
    changed_key: Mutex<HashSet<String>>,
    failing: Mutex<HashSet<String>>,
    reads: Mutex<Vec<(String, Instant)>>,
}

struct Fake(Arc<Shared>);

impl Collector for Fake {
    fn plan(&self, scope: &WatchScope) -> Vec<HostPlan> {
        let WatchScope::App { app_id } = scope else {
            return Vec::new();
        };
        let plans = self.0.plans.lock().unwrap();
        plans.get(app_id).cloned().unwrap_or_default()
    }

    fn access(&self, host_id: &str) -> Access {
        if self.0.unknown_key.lock().unwrap().contains(host_id) {
            Access::NeedsUser(KEY_UNKNOWN.into())
        } else {
            Access::Ready
        }
    }

    fn read(&self, host_id: &str, _: String, _: tokio::sync::watch::Receiver<bool>) -> ReadFuture {
        let shared = self.0.clone();
        let host = host_id.to_string();
        Box::pin(async move {
            let at = Instant::now();
            shared.reads.lock().unwrap().push((host.clone(), at));
            if shared.changed_key.lock().unwrap().contains(&host) {
                return Err(ReadError::NeedsUser(KEY_CHANGED.into()));
            }
            if shared.failing.lock().unwrap().contains(&host) {
                return Err(ReadError::Failed("connection refused".into()));
            }
            Ok(UNIT_OK.to_string())
        })
    }
}

fn plan(host: &str, components: &[&str]) -> HostPlan {
    HostPlan {
        host_id: host.into(),
        components: components
            .iter()
            .map(|c| (c.to_string(), Locator::Unit(format!("{c}.service"))))
            .collect(),
    }
}

/// Every provider poll: the apps it asked for and when.
type Polls = Arc<Mutex<Vec<(BTreeSet<String>, Instant)>>>;

struct Rig {
    runner: Arc<Runner>,
    shared: Arc<Shared>,
    events: Arc<Mutex<Vec<LiveEvent>>>,
    polls: Polls,
    start: Instant,
}

/// A runner over `plans` (app id to hosts) whose rules need every
/// component in `components` and every host in `hosts`.
fn rig(plans: &[(&str, Vec<HostPlan>)], components: &[&str], hosts: &[&str]) -> Rig {
    let shared = Arc::new(Shared::default());
    shared.plans.lock().unwrap().extend(
        plans
            .iter()
            .map(|(app, hosts)| (app.to_string(), hosts.clone())),
    );
    let fixed = Needs {
        components: components.iter().map(|c| c.to_string()).collect(),
        hosts: hosts.iter().map(|h| h.to_string()).collect(),
    };
    let needs: NeedsFn = Arc::new(move |_| fixed.clone());
    let events: Arc<Mutex<Vec<LiveEvent>>> = Arc::default();
    let heard = events.clone();
    let observer: Sink<LiveEvent> = Arc::new(move |event| {
        heard.lock().unwrap().push(event);
        true
    });
    let polls: Polls = Arc::default();
    let asked = polls.clone();
    let poll: PollFn = Arc::new(move |apps| asked.lock().unwrap().push((apps, Instant::now())));
    let runner = Runner::new(
        Handle::current(),
        Arc::new(Fake(shared.clone())),
        observer,
        needs,
        poll,
        Budget::default(),
    );
    Rig {
        runner,
        shared,
        events,
        polls,
        start: Instant::now(),
    }
}

fn config(apps: &[&str], secs: u64) -> Config {
    Config {
        keep_in_tray: true,
        interval: Duration::from_secs(secs),
        apps: apps.iter().map(|a| a.to_string()).collect(),
    }
}

impl Rig {
    /// Read start times of `host`, in whole seconds since the rig began.
    fn times(&self, host: &str) -> Vec<u64> {
        let reads = self.shared.reads.lock().unwrap();
        reads
            .iter()
            .filter(|(seen, _)| seen == host)
            .map(|(_, at)| at.duration_since(self.start).as_secs())
            .collect()
    }

    fn reads(&self) -> usize {
        self.shared.reads.lock().unwrap().len()
    }

    fn polls(&self) -> usize {
        self.polls.lock().unwrap().len()
    }
}

async fn wait(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

#[tokio::test(start_paused = true)]
async fn it_runs_only_while_hidden_with_the_tray_on_and_an_app_switched_on() {
    let rig = rig(&[("a", vec![plan("h1", &["c1"])])], &["c1"], &[]);
    rig.runner.configure(config(&["a"], 60));
    wait(200).await;
    assert_eq!(rig.reads(), 0, "the window is shown");
    assert_eq!(rig.polls(), 0);

    rig.runner.configure(Config {
        keep_in_tray: false,
        ..config(&["a"], 60)
    });
    rig.runner.set_hidden(true);
    wait(200).await;
    assert_eq!(rig.reads(), 0, "the tray is off: closing quits");

    rig.runner.configure(config(&[], 60));
    wait(200).await;
    assert_eq!(rig.reads(), 0, "no app has the switch on");
    assert!(!rig.runner.view().running);

    rig.runner.configure(config(&["a"], 60));
    wait(1).await;
    assert_eq!(rig.reads(), 1);
    assert!(rig.runner.view().running);

    rig.runner.set_hidden(false);
    wait(300).await;
    assert_eq!(rig.reads(), 1, "showing the window stops it");
    assert!(!rig.runner.view().running);
}

#[tokio::test(start_paused = true)]
async fn only_switched_on_apps_are_read_once_per_background_interval() {
    let rig = rig(
        &[
            ("a", vec![plan("h1", &["c1"])]),
            ("b", vec![plan("h2", &["c2"])]),
        ],
        &["c1", "c2"],
        &[],
    );
    rig.runner.configure(config(&["a"], 60));
    rig.runner.set_hidden(true);
    wait(125).await;
    assert_eq!(rig.times("h1"), [0, 60, 120]);
    assert!(rig.times("h2").is_empty(), "b has the switch off");
    let events = rig.events.lock().unwrap();
    assert_eq!(events.len(), 3, "every read reaches the alert engine");
    assert!(matches!(&events[0], LiveEvent::Read { host_id, .. } if host_id == "h1"));
}

#[tokio::test(start_paused = true)]
async fn a_new_interval_restarts_the_mode_with_it() {
    let rig = rig(&[("a", vec![plan("h1", &["c1"])])], &["c1"], &[]);
    rig.runner.configure(config(&["a"], 60));
    rig.runner.set_hidden(true);
    wait(10).await;
    rig.runner.configure(config(&["a"], 30));
    wait(65).await;
    assert_eq!(rig.times("h1"), [0, 10, 40, 70]);
    assert_eq!(rig.runner.view().interval_secs, 30);
}

#[tokio::test(start_paused = true)]
async fn only_what_an_enabled_rule_needs_is_read() {
    let rig = rig(
        &[(
            "a",
            vec![
                plan("h1", &["c1", "c2"]),
                plan("h2", &["c3"]),
                plan("h3", &["c4"]),
            ],
        )],
        &["c1"],
        &["h3"],
    );
    let filtered = Filtered {
        inner: rig.runner.base.clone(),
        needs: rig.runner.needs.clone(),
        marks: Marks::default(),
    };
    let plans = filtered.plan(&WatchScope::App { app_id: "a".into() });
    assert_eq!(plans, [plan("h1", &["c1"]), plan("h3", &[])]);

    rig.runner.configure(config(&["a"], 60));
    rig.runner.set_hidden(true);
    wait(1).await;
    assert_eq!(rig.times("h1"), [0]);
    assert!(rig.times("h2").is_empty(), "no enabled rule reads c3");
    assert_eq!(rig.times("h3"), [0], "a host rule reads its host");
}

#[tokio::test(start_paused = true)]
async fn a_failed_host_backs_off_as_in_the_visible_mode() {
    let rig = rig(&[("a", vec![plan("h1", &["c1"])])], &["c1"], &[]);
    rig.shared.failing.lock().unwrap().insert("h1".into());
    rig.runner.configure(config(&["a"], 60));
    rig.runner.set_hidden(true);
    wait(400).await;
    // 60 s doubled per failure: 120, then 240.
    assert_eq!(rig.times("h1"), [0, 120, 360]);
    let events = rig.events.lock().unwrap();
    assert!(matches!(
        &events[0],
        LiveEvent::Failed {
            retry_in_secs: 120,
            ..
        }
    ));
}

#[tokio::test(start_paused = true)]
async fn a_host_key_unknown_or_changed_is_skipped_without_a_prompt_and_marked() {
    let rig = rig(
        &[(
            "a",
            vec![
                plan("h1", &["c1"]),
                plan("h2", &["c2"]),
                plan("h3", &["c3"]),
            ],
        )],
        &["c1", "c2", "c3"],
        &[],
    );
    rig.shared.changed_key.lock().unwrap().insert("h1".into());
    rig.shared.unknown_key.lock().unwrap().insert("h2".into());
    rig.runner.configure(config(&["a"], 60));
    rig.runner.set_hidden(true);
    wait(290).await;
    assert_eq!(rig.times("h1"), [0], "a changed key is not knocked again");
    assert!(rig.times("h2").is_empty(), "an unknown key never connects");
    assert_eq!(rig.times("h3"), [0, 60, 120, 180, 240]);
    {
        let events = rig.events.lock().unwrap();
        let skipped: Vec<(&str, bool)> = events
            .iter()
            .filter_map(|event| match event {
                LiveEvent::Skipped {
                    host_id, prompted, ..
                } => Some((host_id.as_str(), *prompted)),
                _ => None,
            })
            .collect();
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        assert!(skipped.contains(&("h1", false)));
        assert!(skipped.contains(&("h2", false)));
    }
    let marked = rig.runner.view().marked;
    assert_eq!(
        marked,
        [
            MarkedHost {
                host_id: "h1".into(),
                reason: KEY_CHANGED.into(),
            },
            MarkedHost {
                host_id: "h2".into(),
                reason: KEY_UNKNOWN.into(),
            },
        ]
    );

    // The next start gives a marked host one more chance.
    rig.runner.set_hidden(false);
    rig.shared.changed_key.lock().unwrap().clear();
    rig.runner.set_hidden(true);
    wait(1).await;
    assert_eq!(rig.times("h1"), [0, 290]);
    assert_eq!(rig.runner.view().marked.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn provider_polls_ask_only_for_switched_on_apps_once_per_interval() {
    let rig = rig(&[("a", Vec::new()), ("b", Vec::new())], &[], &[]);
    rig.runner.configure(config(&["b"], 60));
    rig.runner.set_hidden(true);
    wait(125).await;
    let polls = rig.polls.lock().unwrap();
    let times: Vec<u64> = polls
        .iter()
        .map(|(_, at)| at.duration_since(rig.start).as_secs())
        .collect();
    assert_eq!(times, [0, 60, 120]);
    assert!(polls
        .iter()
        .all(|(apps, _)| *apps == BTreeSet::from(["b".to_string()])));
}

#[tokio::test(start_paused = true)]
async fn quit_stops_reads_and_provider_polls_for_good() {
    let rig = rig(&[("a", vec![plan("h1", &["c1"])])], &["c1"], &[]);
    rig.runner.configure(config(&["a"], 60));
    rig.runner.set_hidden(true);
    wait(61).await;
    assert_eq!((rig.reads(), rig.polls()), (2, 2));
    rig.runner.quit();
    rig.runner.set_hidden(false);
    rig.runner.set_hidden(true);
    rig.runner.configure(config(&["a"], 30));
    wait(600).await;
    assert_eq!((rig.reads(), rig.polls()), (2, 2));
    assert!(!rig.runner.view().running);
}

#[tokio::test]
async fn the_needs_follow_the_enabled_rules_the_interval_has_a_floor_and_quit_holds() {
    let app = app_in(&temp_dir());
    let web = host(&app);
    let shop = app.monitoring_add_app("Shop".into()).unwrap().id;
    let added = app
        .monitoring_confirm(shop.clone(), web.clone(), vec![unit("nginx"), unit("api")])
        .unwrap();
    let ids: Vec<String> = added.iter().map(|c| c.id.clone()).collect();
    let apps = BTreeSet::from([shop.clone()]);
    let found = needs(&app, &apps);
    assert_eq!(found.components, ids.iter().cloned().collect());
    assert_eq!(found.hosts, HashSet::from([web.clone()]));
    assert_eq!(needs(&app, &BTreeSet::new()), Needs::default());

    // Turning off service_down of api leaves api out.
    let rule = app
        .monitoring_rules(shop.clone())
        .unwrap()
        .into_iter()
        .find(|r| {
            r.component_id.as_ref() == Some(&ids[1])
                && r.default_key.as_deref() == Some("service_down")
        })
        .unwrap();
    app.monitoring_edit_rule(
        rule.rule.id.as_str().to_string(),
        RuleEdit {
            enabled: Some(false),
            ..RuleEdit::default()
        },
    )
    .unwrap();
    let found = needs(&app, &apps);
    assert_eq!(found.components, HashSet::from([ids[0].clone()]));

    let mut settings = app.monitoring_alert_settings().unwrap();
    assert_eq!(settings.background_secs, 60);
    settings.background_secs = 10;
    let kept = app.monitoring_set_alert_settings(settings).unwrap();
    assert_eq!(kept.background_secs, 30);
    app.monitoring_set_app_background(shop.clone(), true)
        .unwrap();
    let view = app.monitoring_background().unwrap();
    assert_eq!((view.running, view.interval_secs), (false, 30));
    assert_eq!(view.apps, [shop]);

    // After Quit, hiding the window starts nothing.
    app.monitoring_quit();
    app.monitoring_set_window_hidden(true).unwrap();
    assert!(!app.monitoring_background().unwrap().running);
}
