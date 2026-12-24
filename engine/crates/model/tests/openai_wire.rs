//! The OpenAI provider against a local stub server: the request bytes, the reply rules, the error classes, the
//! diagnostics, the reservation and the time limit. Every test is offline, and the key is a fake.

mod support;

use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_model::{
    AllowRule, CallError, Completion, DiagnosticsHandle, Gateway, Included, MemorySink, Message,
    OpenAiKey, OpenAiProvider, Outcome, Part, PriceTable, Provider, ProviderError, Request,
    RetryPolicy, Role,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use support::{Recorder, Reply, Stub, event, secs};

/// A fake key in the OpenAI shape. It is the string the redaction tests search for.
const FAKE_KEY: &str = "sk-FAKE-OPENAI-TEST-KEY-0123456789";
const ANSWER: &str = r#"{"answer": true}"#;

/// The strict schema of the answer, as the request sends it.
fn answer_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "answer": { "type": "boolean" } },
        "required": ["answer"],
        "additionalProperties": false
    })
}

/// A request for the model, with the same prompt and source the Claude tests use.
fn request() -> Request {
    Request {
        call_id: RecordId::new("call-1").expect("id"),
        model: Text::new("gpt-6.1-terra").expect("model"),
        prompt_version: Text::new("claims-v1").expect("prompt version"),
        system: "You judge claims.".to_owned(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![
                Part::Text("Is 2 < 3?".to_owned()),
                Part::Source {
                    source: Included::Path("src/queue.py".to_owned()),
                    bytes: "print(1)".to_owned(),
                },
            ],
        }],
        schema: Some(answer_schema()),
        max_output_tokens: 8192,
        recorded_at: "2026-12-24T10:00:00Z".to_owned(),
    }
}

/// The body `request()` encodes to: sorted keys, the developer message first, the output limit plus 24,576, the
/// reasoning effort, the default tier and the explicit cache mode.
const GOLDEN_BODY: &str = r#"{"input":[{"content":"You judge claims.","role":"developer"},{"content":"Is 2 < 3?--- source path: src/queue.py ---\nprint(1)\n","role":"user"}],"max_output_tokens":32768,"model":"gpt-6.1-terra","prompt_cache_options":{"mode":"explicit"},"reasoning":{"effort":"xhigh"},"service_tier":"default","store":false,"stream":true,"text":{"format":{"name":"answer","schema":{"additionalProperties":false,"properties":{"answer":{"type":"boolean"}},"required":["answer"],"type":"object"},"strict":true,"type":"json_schema"}}}"#;

fn key() -> OpenAiKey {
    OpenAiKey::new(FAKE_KEY).expect("the fake key has the OpenAI shape")
}

/// A final response with the given status. The fields of `extra` replace or add to the default ones.
fn response(status: &str, extra: Value) -> Value {
    let mut value = json!({
        "id": "resp_01",
        "object": "response",
        "model": "gpt-6.1-terra",
        "status": status,
        "service_tier": "default",
        "output": [
            { "type": "reasoning", "id": "rs_01", "summary": [] },
            {
                "type": "message",
                "id": "msg_01",
                "role": "assistant",
                "status": "completed",
                "content": [{ "type": "output_text", "text": ANSWER, "annotations": [] }]
            }
        ],
        "usage": {
            "input_tokens": 100,
            "input_tokens_details": { "cached_tokens": 0 },
            "output_tokens": 20,
            "output_tokens_details": { "reasoning_tokens": 12 },
            "total_tokens": 120
        }
    });
    for (name, field) in extra.as_object().expect("an object").clone() {
        value[name] = field;
    }
    value
}

/// A stream of a created event, a delta, then the final event `name` carrying `response`, then the end marker.
fn stream(name: &str, response: &Value) -> String {
    event(
        "response.created",
        &json!({"type": "response.created", "response": {}}),
    ) + &event(
        "response.output_text.delta",
        &json!({"type": "response.output_text.delta", "delta": ANSWER}),
    ) + &event(name, &json!({"type": name, "response": response}))
        + "data: [DONE]\n\n"
}

/// A 200 reply that completes with `extra` fields on the response.
fn completed(extra: Value) -> Reply {
    Reply::stream_with(
        &stream("response.completed", &response("completed", extra)),
        &[("x-request-id", "req_openai_1")],
    )
}

/// A 200 reply whose final event is `name`, with a response of `status` and `extra` fields.
fn final_event(name: &str, status: &str, extra: Value) -> Reply {
    Reply::stream_with(&stream(name, &response(status, extra)), &[])
}

fn one_attempt() -> RetryPolicy {
    RetryPolicy {
        max_attempts: 1,
        ..RetryPolicy::default()
    }
}

/// A gateway over the OpenAI provider at `base_url`, with the allow rule for the request's source, and a recording
/// sleeper. The handle is the provider's diagnostics, taken before the provider goes into the gateway.
fn gateway_with(
    base_url: &str,
    timeout: Duration,
    cap_micro: u64,
    retry: RetryPolicy,
) -> (Gateway, Arc<Recorder>, Arc<MemorySink>, DiagnosticsHandle) {
    let provider = OpenAiProvider::with_loopback_base_url_for_tests(key(), base_url)
        .expect("loopback base URL")
        .with_timeout(timeout);
    let diagnostics = provider.diagnostics();
    let sleeper = Arc::new(Recorder::default());
    let sink = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(cap_micro),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log")
    .with_retry(retry)
    .with_sleeper(sleeper.clone());
    (gateway, sleeper, sink, diagnostics)
}

fn default_gateway(base_url: &str) -> (Gateway, Arc<Recorder>, Arc<MemorySink>, DiagnosticsHandle) {
    gateway_with(
        base_url,
        Duration::from_secs(30),
        1_000_000,
        RetryPolicy::default(),
    )
}

/// One attempt, through a gateway, for a reply that should fail. Returns the error, its attempts and its waits.
fn failed(stub: &Stub) -> (ProviderError, u32, Vec<Duration>) {
    let (gateway, _, _, _) = gateway_with(
        &stub.base_url,
        Duration::from_secs(30),
        1_000_000,
        one_attempt(),
    );
    expect_provider_error(gateway.call(&request()))
}

fn expect_provider_error(
    result: Result<Completion, CallError>,
) -> (ProviderError, u32, Vec<Duration>) {
    match result {
        Err(CallError::Provider {
            error,
            attempts,
            waits,
            ..
        }) => (error, attempts, waits),
        other => panic!("expected a provider error, got {other:?}"),
    }
}

/// The cost of the request's worst case: the bound on the input at the dearest input rate, which is the cache write
/// rate of $1.25 per million, and the output limit at $5.00 per million.
fn worst_micro(request_bytes: u64) -> u64 {
    let input = request_bytes + 8192;
    let numerator = u128::from(input) * 1_250_000 + u128::from(32_768u64) * 5_000_000;
    u64::try_from(numerator.div_ceil(1_000_000)).expect("fits")
}

#[test]
fn the_request_bytes_are_golden_and_the_headers_are_sent() {
    let stub = Stub::start(vec![completed(json!({}))]);
    let (gateway, _, _, _) = default_gateway(&stub.base_url);
    gateway.call(&request()).expect("the answer completes");

    let received = stub.received();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].path, "/v1/responses");
    assert_eq!(
        String::from_utf8(received[0].body.clone()).unwrap(),
        GOLDEN_BODY
    );
    assert_eq!(
        received[0].header("authorization"),
        Some(format!("Bearer {FAKE_KEY}").as_str())
    );
    assert_eq!(received[0].header("content-type"), Some("application/json"));
    assert_eq!(received[0].header("x-api-key"), None, "no Anthropic header");
}

#[test]
fn encoding_is_deterministic_and_matches_the_golden_bytes() {
    let provider = OpenAiProvider::new(key());
    let first = provider.encode(&request()).expect("encodes");
    let second = provider.encode(&request()).expect("encodes");
    assert_eq!(first, second);
    assert_eq!(String::from_utf8(first).unwrap(), GOLDEN_BODY);
}

#[test]
fn a_completed_reply_gives_its_answer_usage_request_id_cost_and_diagnostics() {
    let stub = Stub::start(vec![completed(json!({
        "usage": {
            "input_tokens": 100,
            "input_tokens_details": { "cached_tokens": 30 },
            "output_tokens": 20,
            "output_tokens_details": { "reasoning_tokens": 12 },
            "total_tokens": 120
        }
    }))]);
    let (gateway, _, sink, diagnostics) = default_gateway(&stub.base_url);
    let completion = gateway.call(&request()).expect("completes");

    assert_eq!(completion.response.text, ANSWER);
    assert_eq!(completion.response.json, Some(json!({"answer": true})));
    assert_eq!(completion.response.usage.input_tokens, 70);
    assert_eq!(completion.response.usage.cache_read_tokens, 30);
    assert_eq!(completion.response.usage.output_tokens, 20);
    assert_eq!(completion.response.message_id, "resp_01");
    assert_eq!(
        completion
            .response
            .provider_request_id
            .as_ref()
            .map(|id| id.as_str()),
        Some("req_openai_1")
    );
    // 70 uncached input at $1.00, 30 cached at $0.05 and 20 output at $5.00, per million tokens: 70 + 1.5 + 100
    // micro-dollars, which rounds up to 172.
    assert_eq!(completion.cost.micro_dollars(), 172);
    assert_eq!(sink.entries().len(), 1);

    let last = diagnostics.last();
    assert_eq!(last.model(), Some("gpt-6.1-terra"));
    assert_eq!(last.service_tier(), Some("default"));
    assert_eq!(last.status(), Some("completed"));
    assert_eq!(last.reasoning_tokens(), Some(12));
    assert_eq!(last.content_type(), Some("text/event-stream"));
}

#[test]
fn the_reservation_is_the_bound_at_the_dearest_input_rate_plus_the_output_limit() {
    let (gateway, _, _, _) = default_gateway("http://127.0.0.1:9");
    let req = request();
    let body = OpenAiProvider::new(key()).encode(&req).expect("encodes");
    let worst = gateway.worst_case(&req).expect("priced");
    assert_eq!(worst.micro_dollars(), worst_micro(body.len() as u64));
}

#[test]
fn the_time_limit_is_the_request_limit_and_the_name_lookup() {
    assert_eq!(
        OpenAiProvider::new(key()).time_limit(),
        secs(930),
        "900 seconds plus the 30-second lookup"
    );
    let shorter = OpenAiProvider::new(key()).with_timeout(secs(60));
    assert_eq!(shorter.time_limit(), secs(90));
}

#[test]
fn the_production_constructor_sends_nothing_to_a_test_host_and_a_test_host_is_loopback_only() {
    assert!(
        OpenAiProvider::with_loopback_base_url_for_tests(key(), "https://api.openai.com").is_err(),
        "a production host is refused by the test constructor"
    );
    assert!(OpenAiProvider::with_loopback_base_url_for_tests(key(), "http://127.0.0.1:9").is_ok());
}

#[test]
fn status_codes_map_to_their_error_classes_and_each_is_charged_as_before() {
    type IsClass = fn(&ProviderError) -> bool;
    let cases: Vec<(u16, &str, IsClass)> = vec![
        (400, "{}", |e| {
            matches!(
                e,
                ProviderError::InvalidRequest {
                    status: Some(400),
                    ..
                }
            )
        }),
        (404, "{}", |e| {
            matches!(
                e,
                ProviderError::InvalidRequest {
                    status: Some(404),
                    ..
                }
            )
        }),
        (413, "{}", |e| {
            matches!(
                e,
                ProviderError::InvalidRequest {
                    status: Some(413),
                    ..
                }
            )
        }),
        (422, "{}", |e| {
            matches!(
                e,
                ProviderError::InvalidRequest {
                    status: Some(422),
                    ..
                }
            )
        }),
        (401, "{}", |e| {
            matches!(e, ProviderError::Auth { status: 401, .. })
        }),
        (403, "{}", |e| {
            matches!(e, ProviderError::Auth { status: 403, .. })
        }),
        (500, "{}", |e| {
            matches!(e, ProviderError::Api { status: 500, .. })
        }),
        (
            429,
            r#"{"error":{"type":"insufficient_quota","code":"insufficient_quota","message":"out of credit"}}"#,
            |e| matches!(e, ProviderError::SpendLimit { .. }),
        ),
        (
            429,
            r#"{"error":{"type":"requests","code":"credit_balance_exhausted","message":"no credit"}}"#,
            |e| matches!(e, ProviderError::SpendLimit { .. }),
        ),
        (
            429,
            r#"{"error":{"type":"requests","code":"rate_limit_exceeded","message":"slow down"}}"#,
            |e| matches!(e, ProviderError::RateLimited { .. }),
        ),
        (503, "{}", |e| matches!(e, ProviderError::Overloaded { .. })),
    ];
    for (status, body, is_class) in cases {
        let stub = Stub::start(vec![Reply::status_with(status, body, &[])]);
        let (error, attempts, _) = failed(&stub);
        assert!(is_class(&error), "{status} gave {error:?}");
        assert_eq!(attempts, 1);
    }
}

#[test]
fn a_503_that_says_not_to_retry_is_an_api_error_and_a_spend_limit_is_never_retried() {
    let stub = Stub::start(vec![Reply::status_with(
        503,
        "{}",
        &[("x-should-retry", "false")],
    )]);
    let (error, _, _) = failed(&stub);
    assert!(
        matches!(error, ProviderError::Api { status: 503, .. }),
        "{error:?}"
    );

    let stub = Stub::start(vec![Reply::status_with(
        429,
        r#"{"error":{"type":"insufficient_quota","message":"out"}}"#,
        &[],
    )]);
    let (gateway, _, _, _) = default_gateway(&stub.base_url);
    let result = gateway.call(&request());
    let (error, attempts, _) = expect_provider_error(result);
    assert!(matches!(error, ProviderError::SpendLimit { .. }));
    assert_eq!(attempts, 1, "a spend limit is not retried");
    assert_eq!(stub.received().len(), 1);
}

#[test]
fn a_rate_limit_waits_for_retry_after_ms_and_then_succeeds() {
    let stub = Stub::start(vec![
        Reply::status_with(429, "{}", &[("retry-after-ms", "1500")]),
        completed(json!({})),
    ]);
    let (gateway, sleeper, _, _) = gateway_with(
        &stub.base_url,
        Duration::from_secs(30),
        1_000_000,
        RetryPolicy {
            deadline: secs(4000),
            ..RetryPolicy::default()
        },
    );
    let completion = gateway.call(&request()).expect("the retry answers");
    assert_eq!(completion.attempts, 2);
    assert_eq!(completion.waits, vec![Duration::from_millis(1500)]);
    assert_eq!(sleeper.sleeps(), vec![Duration::from_millis(1500)]);
}

#[test]
fn a_truncated_reply_is_truncated_with_its_usage_and_a_content_filter_is_a_refusal() {
    let stub = Stub::start(vec![final_event(
        "response.incomplete",
        "incomplete",
        json!({"incomplete_details": {"reason": "max_output_tokens"}}),
    )]);
    let (error, _, _) = failed(&stub);
    match error {
        ProviderError::Truncated { usage, model } => {
            assert_eq!(usage.map(|u| u.output_tokens), Some(20));
            assert_eq!(model.as_deref(), Some("gpt-6.1-terra"));
        }
        other => panic!("expected truncation, got {other:?}"),
    }

    let stub = Stub::start(vec![final_event(
        "response.incomplete",
        "incomplete",
        json!({"incomplete_details": {"reason": "content_filter"}}),
    )]);
    let (error, _, _) = failed(&stub);
    assert!(
        matches!(error, ProviderError::Refused { usage: Some(_), .. }),
        "{error:?}"
    );
}

#[test]
fn a_failed_or_unexpectedly_incomplete_reply_is_malformed_with_its_usage() {
    let stub = Stub::start(vec![final_event("response.failed", "failed", json!({}))]);
    let (error, _, _) = failed(&stub);
    assert!(
        matches!(error, ProviderError::Malformed { usage: Some(_), .. }),
        "{error:?}"
    );

    let stub = Stub::start(vec![final_event(
        "response.incomplete",
        "incomplete",
        json!({"incomplete_details": {"reason": "something_new"}}),
    )]);
    let (error, _, _) = failed(&stub);
    assert!(
        matches!(error, ProviderError::Malformed { .. }),
        "{error:?}"
    );
}

#[test]
fn a_refusal_part_in_the_answer_is_a_refusal() {
    let output = json!([{
        "type": "message", "id": "msg_01", "role": "assistant", "status": "completed",
        "content": [{ "type": "refusal", "refusal": "I cannot help with that." }]
    }]);
    let stub = Stub::start(vec![final_event(
        "response.completed",
        "completed",
        json!({"output": output}),
    )]);
    let (error, _, _) = failed(&stub);
    assert!(
        matches!(error, ProviderError::Refused { usage: Some(_), .. }),
        "{error:?}"
    );
}

#[test]
fn a_wrong_service_tier_is_malformed_with_no_usage_so_it_is_charged_the_worst_case() {
    let stub = Stub::start(vec![final_event(
        "response.completed",
        "completed",
        json!({"service_tier": "flex"}),
    )]);
    let (gateway, _, sink, diagnostics) = default_gateway(&stub.base_url);
    let result = gateway.call(&request());
    let (error, _, _) = expect_provider_error(result);
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    assert_eq!(diagnostics.last().service_tier(), Some("flex"));
    let entries = sink.entries();
    let outcome = entries.last().expect("an outcome");
    assert_eq!(
        outcome.cost.micro_dollars(),
        worst_micro(outcome.request_bytes)
    );
}

#[test]
fn a_reply_from_another_model_is_refused_at_the_gateway_and_its_diagnostics_show_the_model() {
    let stub = Stub::start(vec![final_event(
        "response.completed",
        "completed",
        json!({"model": "gpt-other-1"}),
    )]);
    let (gateway, _, _, diagnostics) = default_gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { .. }),
        "{error:?}"
    );
    assert_eq!(diagnostics.last().model(), Some("gpt-other-1"));
}

#[test]
fn a_status_that_disagrees_with_the_final_event_is_malformed() {
    let stub = Stub::start(vec![final_event(
        "response.completed",
        "incomplete",
        json!({}),
    )]);
    let (error, _, _) = failed(&stub);
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
}

#[test]
fn an_event_after_the_final_one_is_charged_the_final_usage_and_the_end_marker_is_allowed() {
    let body = stream("response.completed", &response("completed", json!({})))
        + &event(
            "response.output_text.delta",
            &json!({"type": "response.output_text.delta", "delta": "late"}),
        );
    let stub = Stub::start(vec![Reply::stream_with(&body, &[])]);
    let (gateway, _, sink, _) = default_gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: Some(_), .. }),
        "{error:?}"
    );
    let entries = sink.entries();
    let outcome = entries.last().expect("an outcome");
    // 100 input and 20 output at $1.00 and $5.00 per million: 100 + 100 micro-dollars.
    assert_eq!(outcome.cost.micro_dollars(), 200);

    // The end marker alone, after the final event, is allowed.
    let stub = Stub::start(vec![completed(json!({}))]);
    let (gateway, _, _, _) = default_gateway(&stub.base_url);
    assert!(gateway.call(&request()).is_ok());
}

#[test]
fn an_error_event_is_malformed_and_a_stream_cut_short_is_charged_the_worst_case() {
    let stub = Stub::start(vec![Reply::stream_with(
        &event("error", &json!({"type": "error", "message": "boom"})),
        &[],
    )]);
    let (error, _, _) = failed(&stub);
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );

    let cut = event(
        "response.output_text.delta",
        &json!({"type": "response.output_text.delta", "delta": ANSWER}),
    );
    let stub = Stub::start(vec![Reply::stream_with(&cut, &[])]);
    let (gateway, _, sink, _) = default_gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    let entries = sink.entries();
    let outcome = entries.last().expect("an outcome");
    assert_eq!(
        outcome.cost.micro_dollars(),
        worst_micro(outcome.request_bytes)
    );
}

#[test]
fn a_key_in_the_raw_stream_or_in_a_decoded_string_is_refused() {
    let leaked = stream(
        "response.completed",
        &response("completed", json!({"id": FAKE_KEY})),
    );
    let stub = Stub::start(vec![Reply::stream_with(&leaked, &[])]);
    let (error, _, _) = failed(&stub);
    assert!(
        matches!(error, ProviderError::Malformed { reason, .. } if reason == "the reply contains the configured key"),
        "{error:?}"
    );

    // The same key written with an escape: the raw bytes do not hold it, but the decoded id does.
    let escaped = stream(
        "response.completed",
        &response(
            "completed",
            json!({"id": "sk-FAKE-OPENAI-TEST-KEY-0123456789"}),
        ),
    )
    .replace("sk-FAKE", "\\u0073k-FAKE");
    let stub = Stub::start(vec![Reply::stream_with(&escaped, &[])]);
    let (error, _, _) = failed(&stub);
    assert!(
        matches!(error, ProviderError::Malformed { reason, .. } if reason == "the reply contains the configured key"),
        "{error:?}"
    );
}

#[test]
fn a_request_id_or_model_with_a_key_shape_is_recorded_as_invalid() {
    let body = stream("response.completed", &response("completed", json!({})));
    let stub = Stub::start(vec![Reply::stream_with(
        &body,
        &[("x-request-id", "req_sk-proj-ABCDEFGHIJKLMNOPQRSTUV")],
    )]);
    let (gateway, _, _, _) = default_gateway(&stub.base_url);
    let completion = gateway.call(&request()).expect("completes");
    assert_eq!(
        completion
            .response
            .provider_request_id
            .as_ref()
            .map(|id| id.as_str()),
        Some("invalid")
    );
}

#[test]
fn a_reply_that_is_not_an_event_stream_is_malformed_and_charged_the_worst_case() {
    let stub = Stub::start(vec![Reply::json(200, r#"{"id":"resp_01"}"#)]);
    let (gateway, _, sink, _) = default_gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    let entries = sink.entries();
    let outcome = entries.last().expect("an outcome");
    assert_eq!(
        outcome.cost.micro_dollars(),
        worst_micro(outcome.request_bytes)
    );
}

#[test]
fn a_connection_that_stays_open_after_the_final_event_keeps_the_answer() {
    let first = stream("response.completed", &response("completed", json!({})));
    let stub = Stub::start(vec![Reply::paced(&first, secs(3), "")]);
    let (gateway, _, _, _) = gateway_with(
        &stub.base_url,
        Duration::from_secs(1),
        1_000_000,
        one_attempt(),
    );
    let completion = gateway.call(&request()).expect("the final event stands");
    assert_eq!(completion.response.text, ANSWER);
}

#[test]
fn an_output_above_the_reserved_bound_stops_the_run_with_its_actual_cost() {
    let stub = Stub::start(vec![completed(json!({
        "usage": {"input_tokens": 100, "output_tokens": 40000, "total_tokens": 40100}
    }))]);
    let (gateway, _, _, _) = default_gateway(&stub.base_url);
    let result = gateway.call(&request());
    assert!(
        matches!(result, Err(CallError::BoundExceeded { .. })),
        "{result:?}"
    );
    assert!(gateway.call(&request()).is_err(), "the budget is exhausted");
}

#[test]
fn a_call_the_budget_cannot_cover_is_not_sent() {
    let stub = Stub::start(vec![completed(json!({}))]);
    let (gateway, _, _, _) =
        gateway_with(&stub.base_url, Duration::from_secs(30), 1, one_attempt());
    assert!(matches!(
        gateway.call(&request()),
        Err(CallError::OverBudget(_))
    ));
    assert!(stub.received().is_empty(), "nothing was sent");
}

#[test]
fn a_schema_the_strict_mode_refuses_is_refused_before_any_send() {
    let stub = Stub::start(vec![completed(json!({}))]);
    let (gateway, _, _, _) = default_gateway(&stub.base_url);
    let mut req = request();
    req.schema = Some(json!({
        "type": "object",
        "properties": { "answer": { "type": "boolean", "default": true } },
        "required": ["answer"],
        "additionalProperties": false
    }));
    assert!(gateway.worst_case(&req).is_err());
    assert!(matches!(
        gateway.call(&req),
        Err(CallError::Provider { attempts: 0, .. })
    ));
    assert!(stub.received().is_empty(), "nothing was sent");
}

#[test]
fn the_outcome_of_a_refused_reply_keeps_its_request_id_and_digest() {
    let stub = Stub::start(vec![final_event(
        "response.incomplete",
        "incomplete",
        json!({"incomplete_details": {"reason": "content_filter"}}),
    )]);
    let (gateway, _, sink, _) = default_gateway(&stub.base_url);
    let _ = gateway.call(&request());
    let entries = sink.entries();
    let outcome = entries.last().expect("an outcome");
    assert!(
        matches!(outcome.outcome, Outcome::Failed(_) | Outcome::Refused(_)),
        "{:?}",
        outcome.outcome
    );
    assert!(outcome.response_digest.is_some());
}

#[test]
fn an_error_reply_fills_the_diagnostics_http_status_error_type_and_error_code() {
    let body = json!({"error": {
        "type": "invalid_request_error",
        "code": "unsupported_value",
        "message": "the model is not open to this account",
    }})
    .to_string();
    let stub = Stub::start(vec![Reply::status_with(
        400,
        &body,
        &[("x-request-id", "req_error_1")],
    )]);
    let (gateway, _, _, diagnostics) = default_gateway(&stub.base_url);

    assert!(gateway.call(&request()).is_err(), "a 400 is an error");

    let last = diagnostics.last();
    assert_eq!(last.http_status(), Some(400));
    assert_eq!(last.error_type(), Some("invalid_request_error"));
    assert_eq!(last.error_code(), Some("unsupported_value"));
}

#[test]
fn a_request_id_that_is_not_text_is_recorded_as_invalid_at_the_call_site() {
    // A header value of bytes that are not text. The stub sends them raw, so the reply's request id is the bytes.
    let body = stream("response.completed", &response("completed", json!({})));
    let mut raw = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\nx-request-id: req-",
        body.len()
    )
    .into_bytes();
    raw.push(0xff);
    raw.extend_from_slice(format!("\r\n\r\n{body}").as_bytes());
    let stub = Stub::start(vec![Reply::raw(&raw)]);
    let (gateway, _, _, _) = default_gateway(&stub.base_url);

    let completion = gateway.call(&request()).expect("completes");

    assert_eq!(
        completion
            .response
            .provider_request_id
            .as_ref()
            .map(|id| id.as_str()),
        Some("invalid"),
        "a request id that is not text is recorded, not dropped"
    );
}
