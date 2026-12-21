//! `Gateway::worst_case` gives the amount `Gateway::call` reserves for each attempt, and refuses what `call` refuses with
//! the same error. It sends nothing, logs nothing, claims no call id and reserves no budget. Every test is offline: the
//! provider is a scripted fake.

use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_model::fake::{FakeProvider, Step};
use hypertrial_model::{
    AllowRule, Attempt, CallError, Failure, Gateway, Included, LogEvent, MAX_OUTPUT_TOKENS,
    MemorySink, Message, Outcome, Part, PriceTable, Provider, ProviderError, Request, Response,
    Role, Usage,
};
use serde_json::{Value, json};
use std::sync::Arc;

const CAP_MICRO_DOLLARS: u64 = 1_000_000_000_000;

/// Lets a test keep a handle on the fake that the gateway owns, so the test can count the attempts that reached it.
struct Shared(Arc<FakeProvider>);

impl Provider for Shared {
    fn name(&self) -> &str {
        self.0.name()
    }

    fn encode(&self, request: &Request) -> Result<Vec<u8>, ProviderError> {
        self.0.encode(request)
    }

    fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, Box<Failure>> {
        self.0.exchange(attempt)
    }
}

struct Rig {
    gateway: Gateway,
    fake: Arc<FakeProvider>,
    sink: Arc<MemorySink>,
}

fn rig(cap_micro_dollars: u64) -> Rig {
    let fake = Arc::new(FakeProvider::new("fake"));
    let sink = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(Shared(Arc::clone(&fake))),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(cap_micro_dollars),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log");
    Rig {
        gateway,
        fake,
        sink,
    }
}

fn answer_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"answer": {"type": "boolean"}},
        "required": ["answer"],
        "additionalProperties": false
    })
}

fn request(
    call: &str,
    model: &str,
    text: &str,
    source: bool,
    output: u32,
    schema: Option<Value>,
) -> Request {
    let mut parts = vec![Part::Text(text.to_owned())];
    if source {
        parts.push(Part::Source {
            source: Included::Path("src/lib.rs".to_owned()),
            bytes: "fn main() {}".to_owned(),
        });
    }
    Request {
        call_id: RecordId::new(call).expect("id"),
        model: Text::new(model).expect("model"),
        prompt_version: Text::new("grid-v1").expect("prompt version"),
        system: if source {
            "You judge code.".to_owned()
        } else {
            String::new()
        },
        messages: vec![Message {
            role: Role::User,
            parts,
        }],
        schema,
        max_output_tokens: output,
        recorded_at: "2026-12-19T00:00:00Z".to_owned(),
    }
}

/// A scripted answer that fits any request in the grid: one input token and one output token, within every bound.
fn script_answer(fake: &FakeProvider, schema: bool) {
    fake.push(Step::Answer {
        text: if schema { r#"{"answer":true}"# } else { "ok" }.to_owned(),
        usage: Usage {
            input_tokens: 1,
            output_tokens: 1,
            ..Usage::default()
        },
    });
}

/// The reservation the first intent of the sink recorded.
fn first_reservation(sink: &MemorySink) -> Cost {
    sink.events()
        .iter()
        .find_map(|event| match event {
            LogEvent::Intent(intent) => Some(intent.reserved),
            _ => None,
        })
        .expect("the call wrote an intent")
}

#[test]
fn worst_case_is_the_reservation_of_the_call_across_a_grid_of_requests() {
    let models = ["claude-haiku-5-5", "claude-sonnet-5-5", "claude-opus-5-5"];
    // 400,000 bytes puts the prompt bound of Haiku above its long-prompt threshold.
    let texts = ["x".to_owned(), "é".repeat(5_000), "a".repeat(400_000)];
    let outputs = [1, 1024, MAX_OUTPUT_TOKENS];
    let schemas = [None, Some(answer_schema())];
    let mut checked = 0;
    for model in models {
        for text in &texts {
            for output in outputs {
                for schema in &schemas {
                    for source in [false, true] {
                        let rig = rig(CAP_MICRO_DOLLARS);
                        let call = format!("call-{checked}");
                        let req = request(&call, model, text, source, output, schema.clone());
                        let label = format!(
                            "{model}, {} bytes, output {output}, schema {}, source {source}",
                            text.len(),
                            schema.is_some()
                        );

                        let worst = rig.gateway.worst_case(&req).expect(&label);
                        assert!(
                            rig.sink.events().is_empty(),
                            "worst_case logs nothing: {label}"
                        );
                        assert_eq!(rig.fake.attempts(), 0, "worst_case sends nothing: {label}");
                        assert!(worst.micro_dollars() > 0, "{label}");

                        script_answer(&rig.fake, schema.is_some());
                        rig.gateway.call(&req).expect(&label);
                        assert_eq!(first_reservation(&rig.sink), worst, "{label}");
                        checked += 1;
                    }
                }
            }
        }
    }
    assert_eq!(checked, 3 * 3 * 3 * 2 * 2);
}

#[test]
fn worst_case_refuses_what_call_refuses_with_the_same_error_and_writes_nothing() {
    let unknown_model = request("call-1", "claude-unpriced-1", "hi", false, 16, None);
    let outside_allow = {
        let mut req = request("call-2", "claude-haiku-5-5", "hi", false, 16, None);
        req.messages[0].parts.push(Part::Source {
            source: Included::Path("secret/key.txt".to_owned()),
            bytes: "data".to_owned(),
        });
        req
    };
    let dot_dot = {
        let mut req = request("call-3", "claude-haiku-5-5", "hi", false, 16, None);
        req.messages[0].parts.push(Part::Source {
            source: Included::Path("src/../secret.txt".to_owned()),
            bytes: "data".to_owned(),
        });
        req
    };
    let unsupported_schema = request(
        "call-4",
        "claude-haiku-5-5",
        "hi",
        false,
        16,
        Some(json!({"type": "object", "pattern": "^x"})),
    );
    let zero_output = request("call-5", "claude-haiku-5-5", "hi", false, 0, None);
    // The allow rule is checked before the price, so a disallowed source wins over an unknown model.
    let both = {
        let mut req = request("call-6", "claude-unpriced-1", "hi", false, 16, None);
        req.messages[0].parts.push(Part::Source {
            source: Included::Path("secret/key.txt".to_owned()),
            bytes: "data".to_owned(),
        });
        req
    };

    for req in [
        unknown_model,
        outside_allow,
        dot_dot,
        unsupported_schema,
        zero_output,
        both,
    ] {
        let rig = rig(CAP_MICRO_DOLLARS);
        let worst = rig.gateway.worst_case(&req);
        assert!(worst.is_err(), "{req:?}");
        assert!(rig.sink.events().is_empty(), "worst_case logs nothing");
        assert_eq!(rig.fake.attempts(), 0);

        let called = rig.gateway.call(&req).expect_err("call refuses it too");
        assert_eq!(
            worst,
            Err(called),
            "worst_case and call give the same refusal"
        );
        let events = rig.sink.events();
        assert_eq!(events.len(), 1, "call writes one refusal entry");
        match &events[0] {
            LogEvent::Outcome(entry) => assert!(
                matches!(entry.outcome, Outcome::Refused(_) | Outcome::Failed(_)),
                "{:?}",
                entry.outcome
            ),
            other => panic!("expected an outcome, got {other:?}"),
        }
    }
}

#[test]
fn worst_case_does_not_claim_the_call_id() {
    let rig = rig(CAP_MICRO_DOLLARS);
    let req = request("call-1", "claude-haiku-5-5", "hi", false, 16, None);
    rig.gateway.worst_case(&req).expect("a worst case");
    rig.gateway.worst_case(&req).expect("and again, unchanged");
    script_answer(&rig.fake, false);
    rig.gateway
        .call(&req)
        .expect("the call id is still free, so the call is made");
}

#[test]
fn worst_case_does_not_check_the_budget_and_call_does() {
    let rig = rig(1);
    let req = request("call-1", "claude-opus-5-5", "hi", false, 16, None);
    let worst = rig
        .gateway
        .worst_case(&req)
        .expect("the amount is reported");
    assert!(worst.micro_dollars() > 1, "the worst case exceeds the cap");
    assert!(rig.sink.events().is_empty());

    match rig.gateway.call(&req) {
        Err(CallError::OverBudget(error)) => assert_eq!(error.required(), worst),
        other => panic!("expected OverBudget, got {other:?}"),
    }
    assert_eq!(rig.fake.attempts(), 0, "nothing was sent");
}
