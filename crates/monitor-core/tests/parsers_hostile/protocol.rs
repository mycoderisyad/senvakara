//! The agent protocol: the frame decoder on a stream cut anywhere, the
//! binary payloads of the handshake and control frames, request JSON and
//! answer payloads.

use senvakara_monitor_core::logline::{LineReader, LineSplitter, Origin};
use senvakara_monitor_core::protocol::{
    answer_hello, cancel_frame, decode_nonce, from_payload, negotiate, ping_frame, pong_frame,
    to_payload, AlertAckParams, Decoder, End, EndStatus, ErrorCode, ErrorReply, Event, EventsPage,
    EventsSinceParams, Frame, Hello, HostRule, LogSource, LogsChunk, LogsRecentParams,
    LogsSearchParams, Mismatch, Point, Request, RuleStateEntry, RuleSummary, RulesGetAnswer,
    RulesPutParams, SeriesChunk, SeriesReadParams, SourceTarget, SourcesPutParams, Tier,
    VersionRange, Welcome, WriteAuth, MAX_FRAME_LEN, SUPPORTED,
};
use senvakara_monitor_core::rules::{
    default_rules, KindKey, RuleId, RuleState, Scope, SignalName, SubjectId,
};
use serde_json::json;

use super::mutate::{chunks, debug_len, fixture, linear, run, Inputs, Rng};

const SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn auth() -> WriteAuth {
    WriteAuth {
        secret: SECRET.into(),
    }
}

/// One frame of every kind, as a desktop and an agent send them.
fn frames() -> Vec<Frame> {
    let hello = Hello {
        accepts: SUPPORTED,
        client: "senvakara 0.5.0".into(),
    };
    vec![
        hello.to_frame(),
        answer_hello(SUPPORTED, "agent 0.5.0", &hello),
        Welcome {
            version: 1,
            agent_accepts: SUPPORTED,
            agent: "agent".into(),
        }
        .to_frame(),
        Mismatch {
            agent_accepts: VersionRange::new(2, 3),
            agent: "agent".into(),
        }
        .to_frame(),
        Request::AgentInfo.to_frame(1),
        ErrorReply::new(ErrorCode::Other(900), "no").to_frame(2),
        End::new(EndStatus::Failed, "stopped").to_frame(3),
        cancel_frame(4),
        ping_frame(u64::MAX),
        pong_frame(7),
    ]
}

#[test]
fn the_frame_decoder_holds_at_most_one_frame_whatever_the_stream() {
    let frames = frames();
    let stream: Vec<u8> = frames.iter().flat_map(|f| f.encode().unwrap()).collect();
    let single: Vec<Vec<u8>> = frames.iter().map(|f| f.encode().unwrap()).collect();
    let mut seeds: Vec<&[u8]> = vec![&stream];
    seeds.extend(single.iter().map(Vec::as_slice));
    let lying = [
        u32::MAX.to_le_bytes().to_vec(),
        MAX_FRAME_LEN
            .to_le_bytes()
            .iter()
            .chain(&[1, 0, 0, 0, 0])
            .copied()
            .collect(),
        [&5u32.to_le_bytes()[..], &[0xee; 5]].concat(),
        [&5u32.to_le_bytes()[..], &[1, 0, 0, 0, 0]]
            .concat()
            .repeat(100_000),
    ];
    let inputs = Inputs::new(0x5eed_0901, &seeds, 1500).with(lying);
    let mut rng = Rng::new(0x5eed_0901);
    run("protocol/Decoder", &inputs, linear, |input| {
        let mut decoder = Decoder::new();
        let mut size = 0;
        'stream: for piece in chunks(&mut rng, input) {
            decoder.push(piece);
            loop {
                match decoder.next_frame() {
                    Ok(Some(frame)) => size += frame.payload.len() + 16,
                    Ok(None) => break,
                    Err(error) => {
                        assert_eq!(decoder.next_frame(), Err(error), "the decoder stays failed");
                        break 'stream;
                    }
                }
            }
            let held = decoder.buffered();
            assert!(
                held < 4 + MAX_FRAME_LEN as usize,
                "{held} B held after reading"
            );
        }
        size + debug_len(&decoder.finish())
    });
}

#[test]
fn handshake_and_control_payloads_decode_or_fail() {
    let payloads: Vec<Vec<u8>> = frames().into_iter().map(|frame| frame.payload).collect();
    let seeds: Vec<&[u8]> = payloads.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0902, &seeds, 3000);
    run("protocol/payload decoders", &inputs, linear, |input| {
        let hello = Hello::decode(input);
        let answer = hello
            .as_ref()
            .map(|hello| answer_hello(SUPPORTED, "agent", hello));
        let mismatch = Mismatch::decode(input);
        let older = mismatch.as_ref().map(|m| m.older(SUPPORTED));
        let welcome = Welcome::decode(input);
        let agreed = welcome
            .as_ref()
            .map(|w| negotiate(w.agent_accepts, SUPPORTED));
        debug_len(&hello)
            + debug_len(&answer)
            + debug_len(&mismatch)
            + debug_len(&older)
            + debug_len(&welcome)
            + debug_len(&agreed)
            + debug_len(&ErrorReply::decode(input))
            + debug_len(&End::decode(input))
            + debug_len(&decode_nonce(input))
    });
}

fn requests() -> Vec<Vec<u8>> {
    let rules: Vec<HostRule> = default_rules(
        &KindKey::new("host"),
        &Scope::Component {
            component: SubjectId::new("host"),
        },
    )
    .into_iter()
    .map(|rule| HostRule {
        rule,
        subjects: Some(vec![SubjectId::new("host")]),
    })
    .collect();
    let mut out: Vec<Vec<u8>> = [
        Request::SeriesRead(SeriesReadParams {
            name: "host.cpu.percent".into(),
            from: 0,
            to: i64::MAX,
            tier: Default::default(),
        }),
        Request::EventsSince(EventsSinceParams {
            cursor: u64::MAX,
            limit: 500,
        }),
        Request::RulesPut(RulesPutParams {
            auth: auth(),
            version: 3,
            rules,
        }),
        Request::AlertAck(AlertAckParams {
            auth: auth(),
            rule: RuleId::new("host.cpu"),
            subject: Some(SubjectId::new("host")),
        }),
        Request::SourcesPut(SourcesPutParams {
            auth: auth(),
            version: 1,
            sources: vec![LogSource {
                id: "ssh".into(),
                app: "shop".into(),
                component: "host".into(),
                target: SourceTarget::Journald {
                    unit: Some("ssh.service".into()),
                    identifiers: vec!["sshd".into()],
                },
            }],
        }),
        Request::LogsSearch(LogsSearchParams {
            query: "level>=warning".into(),
            sources: vec!["ssh".into()],
            from: i64::MIN,
            to: i64::MAX,
            max_lines: u32::MAX,
        }),
        Request::LogsRecent(LogsRecentParams {
            source: "ssh".into(),
        }),
        Request::ContainersList,
    ]
    .iter()
    .map(Request::to_json)
    .collect();
    out.extend([
        json!({"method": "hub.checks.put", "params": {"auth": {"secret": SECRET}, "version": 3,
            "checks": [{"id": "site", "target": {"type": "http", "url": "https://example.org/"}}]}}),
        json!({"method": "hub.sourcemaps.list", "params": {"project_id": 1}}),
        json!({"method": "hub.sourcemaps.delete", "params": {"auth": {"secret": SECRET}, "project_id": 1}}),
        json!({"method": "hub.status"}),
    ]
    .iter()
    .map(|value| serde_json::to_vec(value).unwrap()));
    out
}

#[test]
fn hostile_request_json_is_read_or_refused() {
    let requests = requests();
    let seeds: Vec<&[u8]> = requests.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0903, &seeds, 2000);
    run(
        "protocol/Request::from_json",
        &inputs,
        linear,
        |input| match Request::from_json(input) {
            Ok(request) => {
                let back = Request::from_json(&request.to_json());
                assert!(back.is_ok(), "{request:?} does not read back: {back:?}");
                debug_len(&request) + request.method().len()
            }
            Err(error) => debug_len(&error) + debug_len(&error.code()),
        },
    );
}

#[test]
fn hostile_answer_payloads_are_read_or_refused() {
    let journal = fixture("logs/journal.jsonl");
    let mut splitter = LineSplitter::new();
    let mut reader = LineReader::journal(Origin::default());
    let lines = splitter
        .push(&journal)
        .iter()
        .filter_map(|raw| reader.read(raw).ok())
        .collect();
    let answers = [
        to_payload(&RulesGetAnswer {
            version: 2,
            rules: vec![RuleSummary {
                id: RuleId::new("host.cpu"),
                version: 1,
                signal: SignalName::new("host.cpu.percent"),
                enabled: true,
                supported: true,
                muted_until_ms: Some(i64::MAX),
            }],
            states: vec![RuleStateEntry {
                rule: RuleId::new("host.cpu"),
                state: RuleState::new(SubjectId::new("host")),
            }],
        }),
        to_payload(&SeriesChunk {
            tier: Tier::Raw,
            step_secs: 15,
            points: vec![Point {
                ts: 1,
                min: i64::MIN,
                max: i64::MAX,
                mean: 0.5,
                count: u32::MAX,
            }],
        }),
        to_payload(&EventsPage {
            events: vec![Event {
                seq: 1,
                ts: 2,
                kind: "alert".into(),
                body: json!({"rule": "host.cpu", "value": [1, 2.5, null]}),
            }],
            next_cursor: 2,
            dropped: 0,
            cursor_reset: false,
        }),
        to_payload(&LogsChunk {
            source: "ssh".into(),
            lines,
            truncated: true,
        }),
    ]
    .map(Result::unwrap);
    let seeds: Vec<&[u8]> = answers.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0904, &seeds, 1200);
    run("protocol/from_payload", &inputs, linear, |input| {
        debug_len(&from_payload::<RulesGetAnswer>(input))
            + debug_len(&from_payload::<SeriesChunk>(input))
            + debug_len(&from_payload::<EventsPage>(input))
            + debug_len(&from_payload::<LogsChunk>(input))
    });
}
