//! The rules on the host, alone and behind the protocol.

use std::io::{pipe, PipeWriter, Read, Write};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use senvakara_monitor_core::protocol::{
    from_payload, AlertAckParams, AlertChangeAnswer, AlertMuteParams, Decoder, ErrorCode,
    ErrorReply, EventsPage, EventsSinceParams, Frame, Hello, Kind, Request, Role, RulesGetAnswer,
    RulesPutParams, SecretHash, VersionRange, WriteAuth,
};
use senvakara_monitor_core::rules::{
    default_rules, Condition, KindKey, Origin, Rule, Scope, Severity, SignalName, Value,
};

use super::*;
use crate::clock::{Clock, ManualClock};
use crate::collector::{Collector, Observation, Sample, Scheduler};
use crate::server::{serve_connection, Context, Outcome};
use crate::store::StoreOptions;

/// A whole minute.
const T0: i64 = 1_800_000_000;
const SECRET: &str = "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e";

/// An agent without its socket: store, board, rules and a clock.
struct Agent {
    store: Arc<Mutex<Store>>,
    rules: Arc<Rules>,
    clock: Arc<ManualClock>,
}

impl Agent {
    fn new() -> Self {
        let store = Store::open_in_memory(StoreOptions::default()).unwrap();
        let rules = Rules::load(&store, Arc::new(Board::new())).unwrap();
        Self {
            store: Arc::new(Mutex::new(store)),
            rules: Arc::new(rules),
            clock: Arc::new(ManualClock::new(T0)),
        }
    }

    fn connect(&self) -> Desktop {
        let ctx = Context::new(
            Arc::clone(&self.store),
            Arc::clone(&self.clock) as Arc<dyn Clock>,
            vec![Role::Collector],
        )
        .with_secret(SecretHash::of_secret_hex(SECRET).unwrap())
        .with_rules(Arc::clone(&self.rules));
        Desktop::connect(Arc::new(ctx))
    }

    fn put(&self, version: u64, rules: Vec<HostRule>) -> RulesPutAnswer {
        self.rules.put(&self.store, version, rules).unwrap()
    }

    fn evaluate(&self, at: i64) -> Vec<Transition> {
        self.rules.evaluate(&self.store, at * 1000).unwrap()
    }

    fn post(&self, signal: &str, subject: &str, at: i64, value: f64) {
        self.rules
            .board()
            .post(signal, subject, at * 1000, Value::Number(value));
    }
}

/// The desktop's end of one connection.
struct Desktop {
    to_agent: PipeWriter,
    frames: Receiver<Frame>,
    agent: JoinHandle<Outcome>,
}

impl Desktop {
    fn connect(ctx: Arc<Context>) -> Self {
        let (agent_reads, to_agent) = pipe().unwrap();
        let (mut from_agent, agent_writes) = pipe().unwrap();
        let agent = thread::spawn(move || serve_connection(agent_reads, agent_writes, ctx));
        let (sender, frames) = mpsc::channel();
        thread::spawn(move || {
            let mut decoder = Decoder::new();
            let mut buf = [0u8; 4096];
            while let Ok(read @ 1..) = from_agent.read(&mut buf) {
                decoder.push(&buf[..read]);
                while let Ok(Some(frame)) = decoder.next_frame() {
                    if sender.send(frame).is_err() {
                        return;
                    }
                }
            }
        });
        let mut desktop = Self {
            to_agent,
            frames,
            agent,
        };
        let hello = Hello {
            accepts: VersionRange::new(1, 1),
            client: "senvakara/test".into(),
        };
        desktop.send(&hello.to_frame());
        assert_eq!(desktop.next().kind, Kind::Welcome);
        desktop
    }

    fn send(&mut self, frame: &Frame) {
        self.to_agent.write_all(&frame.encode().unwrap()).unwrap();
    }

    fn next(&self) -> Frame {
        self.frames.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    fn ask(&mut self, id: u32, request: &Request) -> Frame {
        self.send(&request.to_frame(id));
        let frame = self.next();
        assert_eq!(frame.id, id);
        frame
    }

    fn call<T: serde::de::DeserializeOwned>(&mut self, id: u32, request: &Request) -> T {
        let frame = self.ask(id, request);
        assert_eq!(frame.kind, Kind::Response, "{frame:?}");
        from_payload(&frame.payload).unwrap()
    }

    fn refused(&mut self, id: u32, request: &Request) -> ErrorCode {
        let frame = self.ask(id, request);
        assert_eq!(frame.kind, Kind::Error, "{frame:?}");
        ErrorReply::decode(&frame.payload).unwrap().code
    }

    fn leave(self) {
        drop(self.to_agent);
        assert_eq!(self.agent.join().unwrap(), Outcome::Closed);
    }
}

fn auth(secret: &str) -> WriteAuth {
    WriteAuth {
        secret: secret.to_string(),
    }
}

/// The default rules of a host, covering every subject.
fn host_rules() -> Vec<HostRule> {
    let scope = Scope::Component {
        component: SubjectId::new("web-1"),
    };
    default_rules(&KindKey::new("host"), &scope)
        .into_iter()
        .map(|rule| HostRule {
            rule,
            subjects: None,
        })
        .collect()
}

/// A rule over 90 that fires at once and reminds every minute.
fn hot_rule(signal: &str) -> HostRule {
    HostRule {
        rule: Rule {
            id: RuleId::new("hot"),
            name: "Hot".into(),
            description: String::new(),
            signal: SignalName::new(signal),
            condition: Condition::Above { value: 90.0 },
            hold_secs: 0,
            severity: Severity::Critical,
            scope: Scope::Component {
                component: SubjectId::new("web-1"),
            },
            repeat_secs: 60,
            no_data_secs: Some(300),
            enabled: true,
            version: 1,
            origin: Origin::User,
            muted_until_ms: None,
        },
        subjects: None,
    }
}

/// A collector that sees one filesystem 95 % full.
struct FullDisk;

impl Collector for FullDisk {
    fn name(&self) -> &str {
        "full-disk"
    }

    fn interval_secs(&self) -> u32 {
        15
    }

    fn collect(&mut self, _now: i64) -> Result<Vec<Sample>, String> {
        Ok(Vec::new())
    }

    fn observations(&mut self) -> Vec<Observation> {
        vec![Observation {
            signal: DISK_USED_PERCENT.into(),
            subject: "disk:sda1".into(),
            value: Value::Number(95.0),
        }]
    }
}

fn kinds(transitions: &[Transition]) -> Vec<TransitionKind> {
    transitions.iter().map(|t| t.kind).collect()
}

#[test]
fn a_rule_fires_while_no_desktop_is_connected_and_its_event_is_read_once_later() {
    let agent = Agent::new();
    let mut desktop = agent.connect();
    let put = Request::RulesPut(RulesPutParams {
        auth: auth(SECRET),
        version: 1,
        rules: host_rules(),
    });
    let answer: RulesPutAnswer = desktop.call(1, &put);
    // Disk and memory are fed here; SSH, ports and accounts come later.
    assert_eq!((answer.rules, answer.unsupported.len()), (5, 3));
    desktop.leave();

    let mut scheduler =
        Scheduler::new(vec![Box::new(FullDisk)], 15).with_board(Arc::clone(agent.rules.board()));
    // Twelve minutes: the ten-minute hold of "Disk nearly full" passes.
    for step in 0..=48 {
        let now = T0 + 15 * step;
        agent.clock.set(now);
        scheduler.tick(now, &agent.store).unwrap();
        agent.evaluate(now);
    }

    let mut desktop = agent.connect();
    let since = |cursor| Request::EventsSince(EventsSinceParams { cursor, limit: 100 });
    let page: EventsPage = desktop.call(2, &since(0));
    let kinds: Vec<_> = page.events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, ["alert.started_firing"]);
    let body = &page.events[0].body;
    assert_eq!(body["rule"], "default.disk_nearly_full.component:web-1");
    assert_eq!(body["subject"], "disk:sda1");
    assert_eq!(body["notify"], true);
    assert_eq!(page.events[0].ts, T0 + 600);
    let again: EventsPage = desktop.call(3, &since(page.next_cursor));
    assert!(again.events.is_empty());
    let rules: RulesGetAnswer = desktop.call(4, &Request::RulesGet);
    assert_eq!(rules.version, 1);
    assert_eq!(rules.states.len(), 1);
    assert!(rules.states[0].state.is_firing());
    desktop.leave();
}

#[test]
fn a_restarted_agent_continues_the_hold_it_had_started() {
    let agent = Agent::new();
    agent.put(1, host_rules());
    agent.post(DISK_USED_PERCENT, "disk:sda1", T0, 95.0);
    assert!(agent.evaluate(T0).is_empty());
    // The process ends; a new one loads what the store kept.
    let rules = Rules::load(&agent.store.lock().unwrap(), Arc::new(Board::new())).unwrap();
    let agent = Agent {
        rules: Arc::new(rules),
        ..agent
    };
    agent.post(DISK_USED_PERCENT, "disk:sda1", T0 + 600, 96.0);
    let fired = agent.evaluate(T0 + 600);
    assert_eq!(kinds(&fired), [TransitionKind::StartedFiring]);
    assert_eq!(agent.rules.get().version, 1);
}

#[test]
fn an_observation_counts_once_and_silence_leads_to_no_data() {
    let agent = Agent::new();
    let mut rule = hot_rule(DISK_USED_PERCENT);
    rule.subjects = Some(vec![SubjectId::new("disk:sda1")]);
    agent.put(1, vec![rule]);
    agent.post(DISK_USED_PERCENT, "disk:sda1", T0, 50.0);
    agent.post(DISK_USED_PERCENT, "disk:sdb1", T0, 99.0);
    assert!(agent.evaluate(T0).is_empty());
    // Only the covered subject has a state.
    let states = agent.rules.get().states;
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].state.subject.as_str(), "disk:sda1");
    // The board still holds the old value, but it is not new evidence.
    assert!(agent.evaluate(T0 + 200).is_empty());
    let silent = agent.evaluate(T0 + 301);
    assert_eq!(kinds(&silent), [TransitionKind::NoDataStarted]);
}

#[test]
fn an_acknowledged_alert_stops_reminding_and_a_muted_one_resolves_quietly() {
    let agent = Agent::new();
    agent.put(1, vec![hot_rule("cpu.percent")]);
    let hot = RuleId::new("hot");
    agent.post("cpu.percent", "host", T0, 99.0);
    assert_eq!(kinds(&agent.evaluate(T0)), [TransitionKind::StartedFiring]);
    agent.post("cpu.percent", "host", T0 + 60, 99.0);
    assert_eq!(kinds(&agent.evaluate(T0 + 60)), [TransitionKind::RepeatDue]);
    let acked = agent
        .rules
        .acknowledge(&agent.store, &hot, None, T0 * 1000)
        .unwrap();
    assert_eq!(acked, 1);
    agent.post("cpu.percent", "host", T0 + 120, 99.0);
    assert!(agent.evaluate(T0 + 120).is_empty());

    let host = SubjectId::new("host");
    let until = (T0 + 1_000) * 1000;
    agent
        .rules
        .mute(&agent.store, &hot, Some(&host), Some(until), T0 * 1000)
        .unwrap();
    agent.post("cpu.percent", "host", T0 + 180, 10.0);
    let resolved = agent.evaluate(T0 + 180);
    assert_eq!(kinds(&resolved), [TransitionKind::Resolved]);
    assert!(!resolved[0].notify);
    let page = agent.store.lock().unwrap().events_since(0, 10).unwrap();
    let kinds: Vec<_> = page.events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["alert.started_firing", "alert.repeat_due", "alert.resolved"]
    );
}

#[test]
fn writes_need_the_secret_and_a_current_version() {
    let agent = Agent::new();
    let mut desktop = agent.connect();
    let put = |secret: &str, version| {
        Request::RulesPut(RulesPutParams {
            auth: auth(secret),
            version,
            rules: vec![hot_rule("cpu.percent")],
        })
    };
    let wrong = "00".repeat(32);
    assert_eq!(desktop.refused(1, &put(&wrong, 1)), ErrorCode::Unauthorized);
    assert_eq!(
        desktop.refused(2, &put("not hex", 1)),
        ErrorCode::Unauthorized
    );
    assert_eq!(agent.rules.get().version, 0);
    let _: RulesPutAnswer = desktop.call(3, &put(SECRET, 7));
    let _: RulesPutAnswer = desktop.call(4, &put(SECRET, 7));
    assert_eq!(desktop.refused(5, &put(SECRET, 6)), ErrorCode::BadParams);

    let ack = |secret: &str, rule: &str| {
        Request::AlertAck(AlertAckParams {
            auth: auth(secret),
            rule: RuleId::new(rule),
            subject: None,
        })
    };
    assert_eq!(
        desktop.refused(6, &ack(&wrong, "hot")),
        ErrorCode::Unauthorized
    );
    assert_eq!(
        desktop.refused(7, &ack(SECRET, "cold")),
        ErrorCode::NotFound
    );
    let nothing: AlertChangeAnswer = desktop.call(8, &ack(SECRET, "hot"));
    assert_eq!(nothing.changed, 0);
    let mute = Request::AlertMute(AlertMuteParams {
        auth: auth(SECRET),
        rule: RuleId::new("hot"),
        subject: None,
        until_ms: Some((T0 + 3_600) * 1000),
    });
    let muted: AlertChangeAnswer = desktop.call(9, &mute);
    assert_eq!(muted.changed, 1);
    let rules: RulesGetAnswer = desktop.call(10, &Request::RulesGet);
    assert_eq!(rules.version, 7);
    assert_eq!(rules.rules[0].muted_until_ms, Some((T0 + 3_600) * 1000));
    assert!(rules.rules[0].supported);
    desktop.leave();
}

#[test]
fn a_new_rule_set_drops_the_states_of_rules_and_subjects_it_no_longer_covers() {
    let agent = Agent::new();
    agent.put(1, vec![hot_rule("cpu.percent")]);
    agent.post("cpu.percent", "host", T0, 99.0);
    agent.post("cpu.percent", "unit:a.service", T0, 99.0);
    assert_eq!(agent.evaluate(T0).len(), 2);
    let mut narrower = hot_rule("cpu.percent");
    narrower.subjects = Some(vec![SubjectId::new("host")]);
    agent.put(2, vec![narrower]);
    assert_eq!(agent.rules.get().states.len(), 1);
    agent.put(3, Vec::new());
    assert!(agent.rules.get().states.is_empty());
    assert!(agent
        .store
        .lock()
        .unwrap()
        .load_rules()
        .unwrap()
        .states
        .is_empty());
}
