//! Alert rules as stored JSON: a rule, its state and the inbox, read back
//! from hostile text and then run through `evaluate` and `fold_inbox`.

use senvakara_monitor_core::model::AppId;
use senvakara_monitor_core::rules::{
    default_rules, evaluate, fold_inbox, kinds, InboxEntry, KindKey, Rule, RuleState, Scope,
    SubjectId, Value,
};
use serde_json::json;

use super::mutate::{debug_len, linear, run, Inputs, Rng};

/// Observation times: real ones, then the clock running backwards and
/// both ends of the range.
const TIMES: [i64; 8] = [
    1_796_983_200_000,
    1_796_983_260_000,
    1_796_983_200_000 + 86_400_000,
    0,
    -1,
    i64::MIN,
    i64::MAX,
    i64::MAX - 1,
];

fn observations() -> Vec<Option<Value>> {
    vec![
        None,
        Some(Value::Number(95.0)),
        Some(Value::Number(f64::NAN)),
        Some(Value::Number(f64::INFINITY)),
        Some(Value::Number(-f64::MAX)),
        Some(Value::Text("failed".into())),
        Some(Value::Text(String::new())),
    ]
}

/// Stored documents of every default rule kind: the rule, a state it
/// reached after a few evaluations, and the inbox those made.
fn documents() -> Vec<Vec<u8>> {
    let app = AppId::new("shop").unwrap();
    let mut out = Vec::new();
    for kind in [
        kinds::HOST,
        kinds::CONTAINER,
        kinds::SYSTEMD,
        kinds::WEB_ENDPOINT,
    ] {
        let scope = Scope::Kind {
            kind: KindKey::new(kind),
            app: Some(app.clone()),
        };
        for rule in default_rules(&KindKey::new(kind), &scope) {
            let mut state = RuleState::new(SubjectId::new("c1"));
            let mut inbox: Vec<InboxEntry> = Vec::new();
            for (at, value) in TIMES.iter().take(3).zip(observations().iter().skip(1)) {
                let step = evaluate(&rule, &state, value.as_ref(), *at);
                for transition in &step.transitions {
                    fold_inbox(&mut inbox, &app, transition);
                }
                state = step.state;
            }
            let document = json!({"rule": rule, "state": state, "inbox": inbox});
            out.push(serde_json::to_vec(&document).unwrap());
        }
    }
    out
}

#[test]
fn hostile_stored_rules_states_and_inboxes_read_back_and_evaluate() {
    let documents = documents();
    assert!(documents.len() >= 4, "the default rules give documents");
    let seeds: Vec<&[u8]> = documents.iter().map(Vec::as_slice).collect();
    let inputs = Inputs::new(0x5eed_0a01, &seeds, 1500);
    let mut rng = Rng::new(0x5eed_0a01);
    let app = AppId::new("shop").unwrap();
    let observations = observations();
    run(
        "rules/serde+evaluate+fold_inbox",
        &inputs,
        linear,
        |input| {
            let Ok(document) = serde_json::from_slice::<serde_json::Value>(input) else {
                return 0;
            };
            let rule = serde_json::from_value::<Rule>(document["rule"].clone());
            let state = serde_json::from_value::<RuleState>(document["state"].clone());
            let inbox = serde_json::from_value::<Vec<InboxEntry>>(document["inbox"].clone());
            let mut size = debug_len(&rule) + debug_len(&state) + debug_len(&inbox);
            let (Ok(rule), Ok(mut state), Ok(mut inbox)) = (rule, state, inbox) else {
                return size;
            };
            let _ = rule.is_muted(*rng.pick(&TIMES));
            let _ = rule.applies_to(&app, &SubjectId::new("c1"), &KindKey::new(kinds::HOST));
            for _ in 0..12 {
                let now = *rng.pick(&TIMES);
                match rng.below(6) {
                    0 => state.mute_until(*rng.pick(&TIMES)),
                    1 => state.unmute(),
                    2 => {
                        state.acknowledge();
                    }
                    _ => {}
                }
                let step = evaluate(&rule, &state, rng.pick(&observations).as_ref(), now);
                for transition in &step.transitions {
                    fold_inbox(&mut inbox, &app, transition);
                }
                assert!(
                    step.transitions.len() <= 4,
                    "one step emits a few transitions"
                );
                size += debug_len(&step.transitions);
                state = step.state;
            }
            let rules = serde_json::from_slice::<Vec<Rule>>(input);
            size + debug_len(&state) + debug_len(&inbox) + debug_len(&rules)
        },
    );
}
