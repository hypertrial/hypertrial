//! The gateway: budget refusal before send, settlement, the transfer log for every outcome, the allow rule, shared
//! spending across threads, request validation, and the JSON-lines log. Offline: a stub server or an in-test provider.

mod support;

use hypertrial_contracts::{Cost, Digest, Provenance, RecordId, Text};
use hypertrial_model::fake::{FakeProvider, Step};
use hypertrial_model::{
    AllowRule, Attempt, Budget, CallError, ClaudeProvider, Failure, FailureClass, Gateway,
    Included, JsonLinesSink, MemorySink, MonotonicClock, Outcome, PriceTable, Provider,
    ProviderError, RefusalReason, Request, Response, RetryPolicy, StopReason, TransferSink, Usage,
    total_cost,
};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use support::{FAKE_KEY, GOLDEN_BODY, Recorder, Reply, Stub, haiku_answer, key, request};

/// An in-test provider that always answers with `usage` and never touches the network.
struct Canned {
    usage: Usage,
}

impl Provider for Canned {
    fn name(&self) -> &str {
        "canned"
    }

    fn encode(&self, request: &Request) -> Result<Vec<u8>, ProviderError> {
        Ok(format!("{{\"call\":\"{}\"}}", request.call_id).into_bytes())
    }

    fn exchange(&self, attempt: Attempt<'_>) -> Result<Response, Box<Failure>> {
        Ok(Response {
            text: "{\"answer\": true}".to_owned(),
            json: Some(serde_json::json!({"answer": true})),
            stop_reason: StopReason::EndTurn,
            usage: self.usage,
            provider_request_id: None,
            message_id: format!("msg-{}", attempt.number()),
            model: attempt.request().model.to_string(),
            response_digest: Digest::of_bytes(b"{\"answer\": true}"),
            response_bytes: 16,
        })
    }
}

fn prices() -> Arc<PriceTable> {
    Arc::new(PriceTable::builtin().expect("builtin prices"))
}

fn stub_gateway(
    base_url: &str,
    budget_micro: u64,
    sink: Arc<dyn TransferSink>,
    sleeper: Arc<Recorder>,
) -> (Gateway, Arc<Budget>) {
    let cap = Cost::from_micro_dollars(budget_micro);
    let provider =
        ClaudeProvider::with_loopback_base_url_for_tests(key(), base_url).expect("loopback");
    let gateway = Gateway::new(
        Box::new(provider),
        prices(),
        cap,
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink,
        &[],
    )
    .expect("a new log")
    .with_sleeper(sleeper);
    let budget = gateway.budget_handle();
    (gateway, budget)
}

/// The worst case the gateway reserves for `request()`: the body plus the token margin, at the request's output limit.
fn worst_case_for_request() -> u64 {
    prices()
        .price("claude-haiku-5-5")
        .expect("priced")
        .worst_case(u64::try_from(GOLDEN_BODY.len()).unwrap() + 8192, 256)
        .expect("in range")
        .micro_dollars()
}

const ONE_DOLLAR: u64 = 1_000_000;

#[test]
fn a_call_that_would_exceed_the_budget_is_refused_before_it_is_sent() {
    let stub = Stub::start(vec![]);
    let sink = Arc::new(MemorySink::new());
    let (gateway, budget) = stub_gateway(
        &stub.base_url,
        1,
        sink.clone(),
        Arc::new(Recorder::default()),
    );
    let result = gateway.call(&request());
    assert!(
        matches!(result, Err(CallError::OverBudget(_))),
        "{result:?}"
    );
    assert!(stub.received().is_empty(), "nothing reached the provider");
    assert_eq!(budget.spent().micro_dollars(), 0);
    assert_eq!(budget.remaining().micro_dollars(), 1);

    let entries = sink.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].outcome, Outcome::BudgetStopped);
    assert_eq!(entries[0].attempt, 0);
    assert_eq!(entries[0].cost.micro_dollars(), 0);
}

#[test]
fn a_successful_call_settles_to_its_actual_cost() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 100, 20)]);
    let sink = Arc::new(MemorySink::new());
    let (gateway, budget) = stub_gateway(
        &stub.base_url,
        ONE_DOLLAR,
        sink.clone(),
        Arc::new(Recorder::default()),
    );
    let completion = gateway.call(&request()).expect("completes");
    assert_eq!(completion.cost.micro_dollars(), 20);
    assert_eq!(budget.spent().micro_dollars(), 20);
    assert_eq!(budget.remaining().micro_dollars(), ONE_DOLLAR - 20);
}

#[test]
fn a_success_entry_records_what_was_sent_and_what_came_back() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 100, 20)]);
    let sink = Arc::new(MemorySink::new());
    let (gateway, _) = stub_gateway(
        &stub.base_url,
        ONE_DOLLAR,
        sink.clone(),
        Arc::new(Recorder::default()),
    );
    gateway.call(&request()).expect("completes");

    let entries = sink.entries();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.attempt, 1);
    assert_eq!(entry.outcome, Outcome::Succeeded);
    assert_eq!(entry.call_id.as_str(), "call-1");
    assert_eq!(entry.provider, "anthropic");
    assert_eq!(entry.model.as_str(), "claude-haiku-5-5");
    assert_eq!(entry.prompt_version.as_str(), "claims-v1");
    assert_eq!(entry.recorded_at, "2026-12-19T10:00:00Z");
    assert_eq!(
        entry.request_digest,
        Digest::of_bytes(GOLDEN_BODY.as_bytes())
    );
    assert_eq!(entry.request_bytes, GOLDEN_BODY.len() as u64);
    assert_eq!(
        entry.inclusions,
        vec![Included::Path("src/queue.py".to_owned())]
    );
    assert!(entry.response_digest.is_some());
    assert_eq!(
        entry.usage,
        Some(Usage {
            input_tokens: 100,
            output_tokens: 20,
            ..Usage::default()
        })
    );
    assert_eq!(entry.cost.micro_dollars(), 20);
    assert_eq!(entry.provider_request_id.as_deref(), Some("req_test_123"));
}

#[test]
fn a_400_is_charged_the_worst_case_until_zero_charge_statuses_are_confirmed() {
    let stub = Stub::start(vec![Reply::json(400, r#"{"error":{"message":"bad"}}"#)]);
    let sink = Arc::new(MemorySink::new());
    let (gateway, budget) = stub_gateway(
        &stub.base_url,
        ONE_DOLLAR,
        sink.clone(),
        Arc::new(Recorder::default()),
    );
    let result = gateway.call(&request());
    assert!(
        matches!(result, Err(CallError::Provider { attempts: 1, .. })),
        "{result:?}"
    );
    let entries = sink.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].outcome,
        Outcome::Failed(FailureClass::InvalidRequest)
    );
    assert!(entries[0].cost.micro_dollars() > 0);
    assert_eq!(entries[0].usage, None);
    assert_eq!(
        budget.spent().micro_dollars(),
        entries[0].cost.micro_dollars()
    );
}

#[test]
fn each_retry_is_its_own_entry_with_the_wait_before_it() {
    let stub = Stub::start(vec![
        Reply::status_with(
            429,
            r#"{"error":{"message":"slow"}}"#,
            &[("retry-after", "2")],
        ),
        haiku_answer("{\"answer\": true}", 10, 5),
    ]);
    let sink = Arc::new(MemorySink::new());
    let (gateway, _) = stub_gateway(
        &stub.base_url,
        ONE_DOLLAR,
        sink.clone(),
        Arc::new(Recorder::default()),
    );
    gateway.call(&request()).expect("completes");
    let entries = sink.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].attempt, 1);
    assert_eq!(
        entries[0].outcome,
        Outcome::Failed(FailureClass::RateLimited)
    );
    assert_eq!(entries[0].wait_before_ms, 0);
    assert_eq!(entries[1].attempt, 2);
    assert_eq!(entries[1].outcome, Outcome::Succeeded);
    assert_eq!(entries[1].wait_before_ms, 2000);
}

#[test]
fn a_timeout_writes_a_failed_entry_charged_its_worst_case() {
    let stub = Stub::start(vec![
        haiku_answer("{\"answer\": true}", 1, 1).delayed(Duration::from_secs(3)),
    ]);
    let sink = Arc::new(MemorySink::new());
    let provider = ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url)
        .expect("loopback")
        .with_timeout(Duration::from_millis(300));
    let cap = Cost::from_micro_dollars(ONE_DOLLAR);
    let gateway = Gateway::new(
        Box::new(provider),
        prices(),
        cap,
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log")
    .with_sleeper(Arc::new(Recorder::default()));
    let budget = gateway.budget_handle();
    let result = gateway.call(&request());
    assert!(
        matches!(
            result,
            Err(CallError::Provider {
                error: ProviderError::Timeout,
                ..
            })
        ),
        "{result:?}"
    );
    let entries = sink.entries();
    assert_eq!(entries[0].outcome, Outcome::Failed(FailureClass::Timeout));
    // A timed-out attempt may have been billed, so the whole reservation is spent.
    assert_eq!(entries[0].cost.micro_dollars(), worst_case_for_request());
    assert_eq!(budget.spent().micro_dollars(), worst_case_for_request());
}

#[test]
fn a_call_outside_the_allow_rule_is_refused_and_logged_and_never_sent() {
    let stub = Stub::start(vec![]);
    let sink = Arc::new(MemorySink::new());
    let mut secret = request();
    secret.messages[0]
        .parts
        .push(hypertrial_model::Part::Source {
            source: Included::Path("secrets/key.pem".to_owned()),
            bytes: "x".to_owned(),
        });
    let (gateway, budget) = stub_gateway(
        &stub.base_url,
        ONE_DOLLAR,
        sink.clone(),
        Arc::new(Recorder::default()),
    );
    let error = gateway.call(&secret).expect_err("refused");
    assert_eq!(
        error,
        CallError::NotAllowed(Included::Path("secrets/key.pem".to_owned()))
    );
    assert!(stub.received().is_empty());
    assert_eq!(budget.spent().micro_dollars(), 0);
    let entries = sink.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].outcome,
        Outcome::Refused(RefusalReason::NotAllowed)
    );
    assert_eq!(entries[0].attempt, 0);
    assert_eq!(
        entries[0].inclusions,
        vec![
            Included::Path("src/queue.py".to_owned()),
            Included::Path("secrets/key.pem".to_owned()),
        ]
    );
}

#[test]
fn a_path_with_dot_dot_is_refused_even_under_a_matching_glob() {
    let mut escaping = request();
    escaping.messages[0]
        .parts
        .push(hypertrial_model::Part::Source {
            source: Included::Path("src/../secrets/key.pem".to_owned()),
            bytes: "x".to_owned(),
        });
    let sink = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(Canned {
            usage: Usage::default(),
        }),
        prices(),
        Cost::from_micro_dollars(ONE_DOLLAR),
        AllowRule::with_globs(&["**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log");
    assert!(matches!(
        gateway.call(&escaping),
        Err(CallError::NotAllowed(_))
    ));
    assert!(matches!(
        sink.entries()[0].outcome,
        Outcome::Refused(RefusalReason::NotAllowed)
    ));
}

#[test]
fn a_predicate_can_allow_records_that_no_glob_matches() {
    let mut with_record = request();
    // Only the record is included: the request's own source is a path, which this rule does not allow.
    with_record.messages[0].parts.remove(1);
    with_record.messages[0]
        .parts
        .push(hypertrial_model::Part::Source {
            source: Included::Record(RecordId::new("claim-1").expect("id")),
            bytes: "x".to_owned(),
        });
    let gateway = Gateway::new(
        Box::new(Canned {
            usage: Usage {
                input_tokens: 10,
                output_tokens: 10,
                ..Usage::default()
            },
        }),
        prices(),
        Cost::from_micro_dollars(ONE_DOLLAR),
        AllowRule::with_globs(&[])
            .expect("no globs")
            .with_predicate(|inclusion| matches!(inclusion, Included::Record(_))),
        Arc::new(MemorySink::new()),
        &[],
    )
    .expect("a new log");
    assert!(gateway.call(&with_record).is_ok());
}

#[test]
fn an_unknown_model_is_refused_with_nothing_sent_and_no_zero_cost() {
    let stub = Stub::start(vec![]);
    let sink = Arc::new(MemorySink::new());
    let mut unknown = request();
    unknown.model = Text::new("claude-unknown-9").expect("text");
    let (gateway, budget) = stub_gateway(
        &stub.base_url,
        ONE_DOLLAR,
        sink.clone(),
        Arc::new(Recorder::default()),
    );
    let result = gateway.call(&unknown);
    assert!(
        matches!(result, Err(CallError::UnknownModel(ref m)) if m == "claude-unknown-9"),
        "{result:?}"
    );
    assert!(stub.received().is_empty());
    assert_eq!(budget.spent().micro_dollars(), 0);
    assert_eq!(
        sink.entries()[0].outcome,
        Outcome::Refused(RefusalReason::UnknownModel)
    );
}

#[test]
fn an_invalid_request_is_refused_before_anything_is_encoded_or_logged() {
    let sink = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(Canned {
            usage: Usage::default(),
        }),
        prices(),
        Cost::from_micro_dollars(ONE_DOLLAR),
        AllowRule::default(),
        sink.clone(),
        &[],
    )
    .expect("a new log");
    let mut no_messages = request();
    no_messages.messages.clear();
    let mut zero_output = request();
    zero_output.max_output_tokens = 0;
    let mut array_schema = request();
    array_schema.schema = Some(serde_json::json!([1, 2]));
    let mut empty_timestamp = request();
    empty_timestamp.recorded_at = String::new();
    for (i, bad) in [no_messages, zero_output, array_schema, empty_timestamp]
        .into_iter()
        .enumerate()
    {
        let mut bad = bad;
        bad.call_id = RecordId::new(&format!("bad-{i}")).expect("id");
        assert!(matches!(
            gateway.call(&bad),
            Err(CallError::InvalidRequest(_))
        ));
    }
    // Each refusal is logged once, with attempt 0 and the reason, and nothing is sent.
    let refusals: Vec<_> = sink.entries();
    assert_eq!(refusals.len(), 4);
    assert!(refusals.iter().all(|entry| entry.attempt == 0
        && entry.outcome == Outcome::Refused(RefusalReason::InvalidRequest)));
}

#[test]
fn a_completed_call_gives_provenance_and_its_cost_counts_once_in_a_total() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 100, 20)]);
    let sink = Arc::new(MemorySink::new());
    let (gateway, _) = stub_gateway(
        &stub.base_url,
        ONE_DOLLAR,
        sink,
        Arc::new(Recorder::default()),
    );
    let completion = gateway.call(&request()).expect("completes");
    let provenance = completion.provenance();
    assert_eq!(
        provenance,
        Provenance::Model {
            model: Text::new("claude-haiku-5-5").unwrap(),
            prompt_version: Text::new("claims-v1").unwrap(),
            call: RecordId::new("call-1").unwrap(),
            cost: Cost::from_micro_dollars(20),
        }
    );
    // Ten records written by one call are one call in the total.
    let ten = vec![provenance.clone(); 10];
    assert_eq!(total_cost(&ten).unwrap().micro_dollars(), 20);
}

#[test]
fn concurrent_calls_never_spend_more_than_the_cap() {
    // Each call costs 150 micro-dollars, so 32 calls would cost 4,800. A cap of 3,000 must refuse some of them, and it
    // must never be passed, however the threads interleave.
    let cap = 3_000;
    let cap = Cost::from_micro_dollars(cap);
    let sink = Arc::new(MemorySink::new());
    let gateway = Arc::new(
        Gateway::new(
            Box::new(Canned {
                usage: Usage {
                    input_tokens: 1000,
                    output_tokens: 100,
                    ..Usage::default()
                },
            }),
            prices(),
            cap,
            AllowRule::with_globs(&["src/**"]).expect("glob"),
            sink.clone(),
            &[],
        )
        .expect("a new log"),
    );
    let budget = gateway.budget_handle();
    let successes = Arc::new(Mutex::new(0_u64));
    let refusals = Arc::new(Mutex::new(0_u64));
    let handles: Vec<_> = (0..32)
        .map(|i| {
            let gateway = Arc::clone(&gateway);
            let successes = Arc::clone(&successes);
            let refusals = Arc::clone(&refusals);
            thread::spawn(move || {
                let mut call = request();
                call.call_id = RecordId::new(&format!("call-{i}")).expect("id");
                match gateway.call(&call) {
                    Ok(_) => *successes.lock().unwrap() += 1,
                    Err(CallError::OverBudget(_)) => *refusals.lock().unwrap() += 1,
                    Err(other) => panic!("unexpected error: {other:?}"),
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().expect("no thread panicked");
    }
    let ok = *successes.lock().unwrap();
    let refused = *refusals.lock().unwrap();
    assert_eq!(ok + refused, 32);
    assert!(ok >= 1, "the first call fits");
    assert!(refused >= 1, "the cap refused some calls");
    assert_eq!(
        budget.spent().micro_dollars(),
        ok * 150,
        "each success spent its actual cost"
    );
    assert!(budget.spent().micro_dollars() <= cap.micro_dollars());
    assert_eq!(
        sink.entries().len(),
        32,
        "every call wrote exactly one entry"
    );
}

/// A sink that refuses every entry.
struct BrokenSink;

impl TransferSink for BrokenSink {
    fn record(
        &self,
        _event: &hypertrial_model::LogEvent,
    ) -> Result<(), hypertrial_model::SinkError> {
        Err(hypertrial_model::SinkError::new("disk full"))
    }
}

#[test]
fn a_failed_intent_write_sends_nothing_and_charges_nothing() {
    // The intent is written before the send. When it cannot be written, the request must not reach the provider, and
    // the reservation must not be charged its worst case.
    let stub = Stub::start(vec![Reply::stream("")]);
    let cap = Cost::from_micro_dollars(ONE_DOLLAR);
    let provider =
        ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url).expect("loopback");
    let gateway = Gateway::new(
        Box::new(provider),
        prices(),
        cap,
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        Arc::new(BrokenSink),
        &[],
    )
    .expect("a new log");
    let budget = gateway.budget_handle();
    let result = gateway.call(&request());
    assert!(matches!(result, Err(CallError::Log { .. })), "{result:?}");
    assert!(stub.received().is_empty(), "nothing may be sent");
    assert_eq!(budget.spent().micro_dollars(), 0);
    assert_eq!(budget.remaining().micro_dollars(), ONE_DOLLAR);
}

#[test]
fn request_validation_rejects_the_empty_and_the_impossible() {
    let mut empty_content = request();
    empty_content.messages[0].parts = Vec::new();
    assert!(empty_content.validate().is_err());
    assert!(request().validate().is_ok());
}

#[test]
fn json_lines_writes_one_parseable_object_per_entry_and_no_key() {
    let stub = Stub::start(vec![
        Reply::json(400, r#"{"error":{"message":"bad"}}"#),
        haiku_answer("{\"answer\": true}", 10, 5),
    ]);
    let sink = Arc::new(JsonLinesSink::new(Vec::<u8>::new()));
    let (gateway, _) = stub_gateway(
        &stub.base_url,
        ONE_DOLLAR,
        sink.clone(),
        Arc::new(Recorder::default()),
    );
    assert!(gateway.call(&request()).is_err());
    // A call id may be used once per gateway, so the second call has its own id.
    let mut second = request();
    second.call_id = RecordId::new("call-2").expect("id");
    assert!(gateway.call(&second).is_ok());
    drop(gateway);
    let bytes = Arc::try_unwrap(sink).expect("sole owner").into_inner();
    let text = String::from_utf8(bytes).expect("utf-8");
    let lines: Vec<&str> = text.lines().collect();
    // Each call writes an intent and an outcome: two calls, four lines.
    assert_eq!(lines.len(), 4);
    for line in &lines {
        let value: serde_json::Value = serde_json::from_str(line).expect("each line is JSON");
        assert_eq!(value["provider"], "anthropic");
        assert!(value["request_digest"].as_str().unwrap().len() == 64);
    }
    assert!(!text.contains(FAKE_KEY));
    assert!(lines[0].contains("\"event\":\"intent\""));
    assert!(lines[1].contains("\"failed\":\"invalid_request\""));
    assert!(lines[2].contains("\"event\":\"intent\""));
    assert!(lines[3].contains("\"succeeded\""));
}

#[test]
fn nothing_the_gateway_exposes_prints_the_key() {
    let stub = Stub::start(vec![Reply::json(401, r#"{"error":{"message":"bad key"}}"#)]);
    let sink = Arc::new(MemorySink::new());
    let (gateway, budget) = stub_gateway(
        &stub.base_url,
        ONE_DOLLAR,
        sink.clone(),
        Arc::new(Recorder::default()),
    );
    let result = gateway.call(&request());
    let outputs = [
        format!("{result:?}"),
        format!("{gateway:?}"),
        format!("{budget:?}"),
        format!("{:?}", sink.entries()),
        format!("{:?}", key()),
        format!("{}", key()),
    ];
    for output in outputs {
        assert!(!output.contains(FAKE_KEY), "key printed: {output}");
    }
}

/// An in-test provider that always fails with a refused connection, which left no request byte.
struct Refused;

impl Provider for Refused {
    fn name(&self) -> &str {
        "refused"
    }

    fn encode(&self, request: &Request) -> Result<Vec<u8>, ProviderError> {
        Ok(format!("{{\"call\":\"{}\"}}", request.call_id).into_bytes())
    }

    fn exchange(&self, _attempt: Attempt<'_>) -> Result<Response, Box<Failure>> {
        Err(Failure::without_reply(ProviderError::Transport {
            before_send: true,
            message: "the connection was refused",
        }))
    }
}

/// A monotonic clock that reads the scripted instants in order, then keeps reading the last one.
struct Script {
    instants: Vec<Duration>,
    next: Mutex<usize>,
}

impl Script {
    fn new(millis: &[u64]) -> Self {
        Self {
            instants: millis.iter().map(|ms| Duration::from_millis(*ms)).collect(),
            next: Mutex::new(0),
        }
    }
}

impl MonotonicClock for Script {
    fn now(&self) -> Duration {
        let mut next = self.next.lock().expect("the clock lock");
        let at = (*next).min(self.instants.len() - 1);
        *next += 1;
        self.instants[at]
    }
}

fn timed_gateway(
    provider: Box<dyn Provider>,
    budget_micro: u64,
    sink: Arc<dyn TransferSink>,
    clock: Script,
) -> Gateway {
    Gateway::new(
        provider,
        prices(),
        Cost::from_micro_dollars(budget_micro),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink,
        &[],
    )
    .expect("a new log")
    .with_retry(RetryPolicy {
        max_attempts: 1,
        ..RetryPolicy::default()
    })
    .with_sleeper(Arc::new(Recorder::default()))
    .with_monotonic_clock(Arc::new(clock))
}

#[test]
fn an_attempt_records_the_time_its_exchange_took() {
    let sink = Arc::new(MemorySink::new());
    let gateway = timed_gateway(
        Box::new(Canned {
            usage: Usage {
                input_tokens: 100,
                output_tokens: 20,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
            },
        }),
        ONE_DOLLAR,
        sink.clone(),
        Script::new(&[100, 1_600]),
    );
    gateway.call(&request()).expect("completes");
    let entries = sink.entries();
    assert_eq!(entries[0].elapsed_ms, Some(1_500));
    assert_eq!(entries[0].cause, None, "a success has no cause");
}

#[test]
fn a_failed_attempt_records_its_time_and_the_phrase_of_its_failure() {
    let sink = Arc::new(MemorySink::new());
    let gateway = timed_gateway(
        Box::new(Refused),
        ONE_DOLLAR,
        sink.clone(),
        Script::new(&[0, 40]),
    );
    let error = gateway
        .call(&request())
        .expect_err("the connection is refused");
    assert!(
        matches!(error, CallError::Provider { attempts: 1, .. }),
        "{error:?}"
    );
    let entries = sink.entries();
    assert_eq!(entries[0].outcome, Outcome::Failed(FailureClass::Transport));
    assert_eq!(entries[0].elapsed_ms, Some(40));
    assert_eq!(
        entries[0].cause.as_deref(),
        Some("the connection was refused")
    );
}

#[test]
fn a_refused_call_made_no_exchange_so_it_has_no_elapsed_time() {
    let sink = Arc::new(MemorySink::new());
    // A cap of one micro-dollar cannot cover any call, so the call is stopped before its exchange.
    let gateway = timed_gateway(
        Box::new(Canned {
            usage: Usage {
                input_tokens: 100,
                output_tokens: 20,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
            },
        }),
        1,
        sink.clone(),
        Script::new(&[0]),
    );
    assert!(matches!(
        gateway.call(&request()),
        Err(CallError::OverBudget(_))
    ));
    let entries = sink.entries();
    assert_eq!(entries[0].attempt, 0);
    assert_eq!(entries[0].elapsed_ms, None);
    assert_eq!(entries[0].cause, None);
}

/// An in-test provider whose request cannot be encoded, so nothing is sent.
struct Unencodable;

impl Provider for Unencodable {
    fn name(&self) -> &str {
        "unencodable"
    }

    fn encode(&self, _request: &Request) -> Result<Vec<u8>, ProviderError> {
        Err(ProviderError::InvalidRequest {
            status: None,
            message: "the request cannot be encoded".to_owned(),
        })
    }

    fn exchange(&self, _attempt: Attempt<'_>) -> Result<Response, Box<Failure>> {
        unreachable!("a request that does not encode is never sent")
    }
}

#[test]
fn a_request_that_cannot_be_encoded_is_a_failed_refusal_with_its_cause() {
    let sink = Arc::new(MemorySink::new());
    let gateway = timed_gateway(
        Box::new(Unencodable),
        ONE_DOLLAR,
        sink.clone(),
        Script::new(&[0]),
    );
    let error = gateway.call(&request()).expect_err("it does not encode");
    assert!(
        matches!(error, CallError::Provider { attempts: 0, .. }),
        "{error:?}"
    );
    let entries = sink.entries();
    assert_eq!(entries[0].attempt, 0);
    assert_eq!(
        entries[0].outcome,
        Outcome::Failed(FailureClass::InvalidRequest)
    );
    assert_eq!(entries[0].elapsed_ms, None, "nothing was exchanged");
    assert_eq!(
        entries[0].cause.as_deref(),
        Some("the request cannot be encoded")
    );
}

#[test]
fn a_retry_after_a_failure_before_the_send_is_charged_nothing() {
    let fake = FakeProvider::new("fake");
    fake.push(Step::Fail(ProviderError::Transport {
        before_send: true,
        message: "the connection was refused",
    }));
    fake.push(Step::Answer {
        text: "{\"answer\": true}".to_owned(),
        usage: Usage {
            input_tokens: 100,
            output_tokens: 20,
            cache_write_tokens: 0,
            cache_read_tokens: 0,
        },
    });
    let sink = Arc::new(MemorySink::new());
    let sleeper = Arc::new(Recorder::default());
    let gateway = Gateway::new(
        Box::new(fake),
        prices(),
        Cost::from_micro_dollars(ONE_DOLLAR),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log")
    .with_sleeper(sleeper.clone());
    let completion = gateway.call(&request()).expect("the retry answers");
    assert_eq!(completion.attempts, 2);
    let entries = sink.entries();
    assert_eq!(entries[0].outcome, Outcome::Failed(FailureClass::Transport));
    assert_eq!(
        entries[0].cost.micro_dollars(),
        0,
        "a failure before the send is charged nothing"
    );
    assert_eq!(entries[1].outcome, Outcome::Succeeded);
    assert_eq!(completion.cost, entries[1].cost);
    assert!(entries[1].cost.micro_dollars() > 0);
    assert_eq!(sleeper.sleeps().len(), 1, "the retry waited once");
}

#[test]
fn a_retry_the_budget_cannot_cover_is_not_made_and_the_error_says_so() {
    let probe = Gateway::new(
        Box::new(FakeProvider::new("fake")),
        prices(),
        Cost::from_micro_dollars(ONE_DOLLAR),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        Arc::new(MemorySink::new()),
        &[],
    )
    .expect("a new log");
    // A cap of exactly one worst case: the first attempt fits, and its retry's reservation does not, because the retry is
    // reserved before the failed attempt is settled.
    let worst = probe.worst_case(&request()).expect("priced");
    let fake = FakeProvider::new("fake");
    fake.push(Step::Fail(ProviderError::Transport {
        before_send: true,
        message: "the connection was refused",
    }));
    let sink = Arc::new(MemorySink::new());
    let sleeper = Arc::new(Recorder::default());
    let gateway = Gateway::new(
        Box::new(fake),
        prices(),
        worst,
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log")
    .with_sleeper(sleeper.clone());
    match gateway.call(&request()) {
        Err(CallError::RetryOverBudget {
            error,
            attempts,
            waits,
            cost,
        }) => {
            assert_eq!(
                error,
                ProviderError::Transport {
                    before_send: true,
                    message: "the connection was refused",
                }
            );
            assert_eq!(attempts, 1);
            assert!(waits.is_empty(), "no retry was made, so nothing waited");
            assert_eq!(cost.micro_dollars(), 0);
        }
        other => panic!("expected the budget to refuse the retry, got {other:?}"),
    }
    assert_eq!(
        sink.entries().len(),
        1,
        "the one attempt is logged, and no retry is"
    );
    assert!(sleeper.sleeps().is_empty());
    assert_eq!(gateway.budget().remaining(), worst);
}

#[test]
fn a_rate_limit_whose_retry_the_budget_cannot_cover_is_charged_its_worst_case_and_leaves_nothing() {
    let probe = Gateway::new(
        Box::new(FakeProvider::new("fake")),
        prices(),
        Cost::from_micro_dollars(ONE_DOLLAR),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        Arc::new(MemorySink::new()),
        &[],
    )
    .expect("a new log");
    let worst = probe.worst_case(&request()).expect("priced");
    let fake = FakeProvider::new("fake");
    fake.push(Step::Fail(ProviderError::RateLimited {
        retry_after: None,
        message: "slow down".to_owned(),
    }));
    let sink = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(fake),
        prices(),
        worst,
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log");
    match gateway.call(&request()) {
        Err(CallError::RetryOverBudget {
            error,
            attempts,
            waits,
            cost,
        }) => {
            assert_eq!(
                error,
                ProviderError::RateLimited {
                    retry_after: None,
                    message: "slow down".to_owned(),
                }
            );
            assert_eq!(attempts, 1);
            assert!(waits.is_empty(), "no retry was made, so nothing waited");
            assert_eq!(cost, worst, "the sent attempt is charged its worst case");
        }
        other => panic!("expected the budget to refuse the retry, got {other:?}"),
    }
    assert_eq!(
        gateway.budget().remaining(),
        Cost::from_micro_dollars(worst.micro_dollars() - worst.micro_dollars())
    );
    assert_eq!(
        sink.entries().len(),
        1,
        "the one attempt is logged, and no retry is"
    );
}

#[test]
fn an_accepted_reply_from_a_provider_with_no_request_id_still_logs_its_digest_and_length() {
    // `Canned` sends no request id. Its `Response` carries the digest and length of its body, so the accepted entry
    // keeps them without a request id.
    let sink = Arc::new(MemorySink::new());
    let gateway = timed_gateway(
        Box::new(Canned {
            usage: Usage {
                input_tokens: 100,
                output_tokens: 20,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
            },
        }),
        ONE_DOLLAR,
        sink.clone(),
        Script::new(&[0, 1]),
    );
    let completion = gateway.call(&request()).expect("completes");
    let entries = sink.entries();
    assert_eq!(entries[0].provider_request_id, None);
    assert_eq!(
        entries[0].response_digest,
        Some(completion.response.response_digest)
    );
    assert_eq!(
        entries[0].response_bytes,
        Some(u64::try_from(completion.response.text.len()).expect("fits"))
    );
}

#[test]
fn approved_wire_bytes_cover_free_text_sources_and_schema_before_send() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 100, 20)]);
    let provider = ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url).unwrap();
    let allow = AllowRule::with_globs(&["src/**"]).unwrap().restrict_bodies(
        [Digest::of_bytes(GOLDEN_BODY.as_bytes())]
            .into_iter()
            .collect(),
    );
    let sink = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(provider),
        prices(),
        Cost::from_micro_dollars(ONE_DOLLAR),
        allow,
        sink.clone(),
        &[],
    )
    .unwrap();
    let mut injected = request();
    injected.call_id = RecordId::new("call-injected").unwrap();
    injected.system.push_str("unapproved instruction");
    assert!(matches!(
        gateway.call(&injected),
        Err(CallError::InvalidRequest(_))
    ));
    let mut changed = request();
    changed.call_id = RecordId::new("call-changed").unwrap();
    changed.messages[0]
        .parts
        .push(hypertrial_model::Part::Source {
            source: Included::Path("src/allowed.py".into()),
            bytes: "unapproved generated content".into(),
        });
    assert!(matches!(
        gateway.call(&changed),
        Err(CallError::InvalidRequest(_))
    ));
    assert_eq!(gateway.budget_handle().spent().micro_dollars(), 0);
    assert!(stub.received().is_empty());
    assert!(
        sink.entries()
            .iter()
            .all(|e| e.outcome == Outcome::Refused(RefusalReason::NotAllowed))
    );
    gateway.call(&request()).unwrap();
    assert_eq!(stub.received().len(), 1);
}
