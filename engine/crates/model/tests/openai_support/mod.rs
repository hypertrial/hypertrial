//! What the OpenAI test files share: a fake key, requests, final responses and event streams in the shape the API sends,
//! the reservation the spec gives a bound, and a gateway over a loopback stub. Every key here is fake and every server is
//! on 127.0.0.1. The stub is the one `support` provides.

#![allow(dead_code)]

use crate::support::{Recorder, Reply, event};
use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_model::{
    AllowRule, CallError, Completion, DiagnosticsHandle, Gateway, Included, MemorySink, Message,
    OpenAiKey, OpenAiProvider, Part, PriceTable, Provider, ProviderError, Request, RetryPolicy,
    Role,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// A fake key in the OpenAI shape. The tests search replies, errors and logs for it.
pub const FAKE_KEY: &str = "sk-FAKE-OPENAI-TEST-KEY-0123456789";
/// The same key with its `sk-` written as a JSON escape. It decodes to `FAKE_KEY`.
pub const ESCAPED_KEY: &str = r"\u0073k-FAKE-OPENAI-TEST-KEY-0123456789";
/// The answer a schema-bound request expects.
pub const ANSWER: &str = r#"{"answer": true}"#;
/// The model of every request here. The price table prices it, and its cache prices are confirmed.
pub const MODEL: &str = "gpt-6.1-terra";
/// The reason a reply that holds the key is refused with.
pub const KEY_REASON: &str = "the reply contains the configured key";
/// One mebibyte, in bytes.
pub const MIB: usize = 1024 * 1024;
/// The end marker, which is data and not JSON.
pub const DONE: &str = "data: [DONE]\n\n";

pub fn key() -> OpenAiKey {
    OpenAiKey::new(FAKE_KEY).expect("the fake key has the OpenAI shape")
}

pub fn answer_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "answer": { "type": "boolean" } },
        "required": ["answer"],
        "additionalProperties": false
    })
}

/// A request with the given call id and the strict answer schema, so the answer must be JSON.
pub fn request_named(call_id: &str) -> Request {
    Request {
        call_id: RecordId::new(call_id).expect("id"),
        model: Text::new(MODEL).expect("model"),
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

pub fn request() -> Request {
    request_named("call-1")
}

/// The same request with no schema, so the answer is text and is not parsed.
pub fn request_without_schema() -> Request {
    Request {
        schema: None,
        ..request()
    }
}

/// The encoded request body of `request` for the provider, in bytes.
pub fn body_len(request: &Request) -> usize {
    OpenAiProvider::new(key())
        .encode(request)
        .expect("the request encodes")
        .len()
}

/// A request whose encoded body is exactly `bytes` long, so its input bound is `bytes` plus 8,192. Its text is ASCII
/// letters, one byte each, so the body grows by exactly one byte for each letter added.
pub fn request_of_body_bytes(bytes: usize) -> Request {
    let with_text = |text: String| Request {
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(text)],
        }],
        ..request()
    };
    let fixed = body_len(&with_text(String::new()));
    let padding = bytes
        .checked_sub(fixed)
        .expect("the target is above the fixed part of the body");
    let padded = with_text("a".repeat(padding));
    assert_eq!(body_len(&padded), bytes, "the body is exactly the target");
    padded
}

/// A message item whose content is `parts`, as the API sends it.
pub fn message(parts: &[Value]) -> Value {
    json!({
        "type": "message",
        "id": "msg_01",
        "role": "assistant",
        "status": "completed",
        "content": parts
    })
}

/// An `output_text` part with `text`.
pub fn text(text: &str) -> Value {
    json!({ "type": "output_text", "text": text, "annotations": [] })
}

/// A final response with `status`, as the API sends it: the model, the default tier, one reasoning item, one message whose
/// text is `ANSWER`, and usage of 100 input and 20 output tokens, 12 of the output being reasoning.
pub fn response(status: &str) -> Value {
    json!({
        "id": "resp_01",
        "object": "response",
        "model": MODEL,
        "status": status,
        "service_tier": "default",
        "output": [
            { "type": "reasoning", "id": "rs_01", "summary": [] },
            message(&[text(ANSWER)])
        ],
        "usage": {
            "input_tokens": 100,
            "input_tokens_details": { "cached_tokens": 0 },
            "output_tokens": 20,
            "output_tokens_details": { "reasoning_tokens": 12 },
            "total_tokens": 120
        }
    })
}

/// `base` with `fields` set at its top level, each one replacing the field of the same name.
pub fn with(mut base: Value, fields: Value) -> Value {
    for (name, value) in fields.as_object().expect("an object").clone() {
        base[name] = value;
    }
    base
}

/// `base` without the top-level fields `names`.
pub fn without(mut base: Value, names: &[&str]) -> Value {
    for name in names {
        base.as_object_mut().expect("an object").remove(*name);
    }
    base
}

/// One event whose data is `data`, exactly as written, so that it can hold escapes and repeated keys. The name is the
/// `event` field, which is left out when `name` is `None`.
pub fn raw_event(name: Option<&str>, data: &str) -> String {
    match name {
        Some(name) => format!("event: {name}\ndata: {data}\n\n"),
        None => format!("data: {data}\n\n"),
    }
}

/// A `response.created` event and a text delta with the answer: the events before a final one.
pub fn opening() -> String {
    event(
        "response.created",
        &json!({"type": "response.created", "response": {}}),
    ) + &event(
        "response.output_text.delta",
        &json!({"type": "response.output_text.delta", "delta": ANSWER}),
    )
}

/// The final event `name`, carrying `response`.
pub fn final_event(name: &str, response: &Value) -> String {
    event(name, &json!({"type": name, "response": response}))
}

/// A whole stream: the opening events, the final event `name` carrying `response`, then the end marker.
pub fn stream(name: &str, response: &Value) -> String {
    opening() + &final_event(name, response) + DONE
}

/// A stream whose final event is `completed`, with `extra` fields set on its response.
pub fn completed_stream(extra: Value) -> String {
    stream("response.completed", &with(response("completed"), extra))
}

/// A 200 event stream reply with the given events.
pub fn reply(events: &str) -> Reply {
    Reply::stream_with(events, &[])
}

/// A final response written as text, with `usage` as it is given, so that it can hold counts a JSON number of this crate
/// cannot, and repeated keys. Its other fields are those of `response("completed")`.
pub fn raw_response(usage: &str) -> String {
    let answer = message(&[text(ANSWER)]);
    format!(
        r#"{{"id":"resp_01","model":"{MODEL}","status":"completed","service_tier":"default","output":[{answer}],"usage":{usage}}}"#
    )
}

/// A whole stream whose final event is `response.completed` carrying `response`, written as text.
pub fn raw_completed_stream(response: &str) -> String {
    opening()
        + &raw_event(
            Some("response.completed"),
            &format!(r#"{{"type":"response.completed","response":{response}}}"#),
        )
        + DONE
}

/// A 200 reply whose final event is `response.completed` with the usage text `usage`.
pub fn raw_completed(usage: &str) -> Reply {
    reply(&raw_completed_stream(&raw_response(usage)))
}

/// A 200 reply whose final event is `completed` with `extra` fields on its response, and a request id.
pub fn completed(extra: Value) -> Reply {
    Reply::stream_with(
        &completed_stream(extra),
        &[("x-request-id", "req_openai_1")],
    )
}

/// The reservation the spec gives an input bound of `bound` tokens: the bound at the dearest input rate, which is the
/// cache-write rate of $1.25 per million, and the output limit of 32,768 tokens at $5.00 per million. Above 272,000 tokens
/// the long-prompt rates apply instead, $2.50 and $7.50 per million. The sum is rounded up to a whole micro-dollar.
pub fn reservation_micro(bound: u64) -> u64 {
    let (write_rate, output_rate) = if bound > 272_000 {
        (2_500_000u128, 7_500_000u128)
    } else {
        (1_250_000u128, 5_000_000u128)
    };
    let numerator = u128::from(bound) * write_rate + 32_768u128 * output_rate;
    u64::try_from(numerator.div_ceil(1_000_000)).expect("the reservation fits")
}

/// The reservation of a request whose encoded body is `body` bytes: its bound is the body plus 8,192.
pub fn reservation_for_body(body: usize) -> u64 {
    reservation_micro(body as u64 + 8_192)
}

/// The reservation of `request()`.
pub fn request_reservation() -> u64 {
    reservation_for_body(body_len(&request()))
}

/// A gateway over the OpenAI provider at `base_url`, with the allow rule for `src/**`, and what a test reads from it.
pub struct Harness {
    pub gateway: Gateway,
    pub sleeps: Arc<Recorder>,
    pub sink: Arc<MemorySink>,
    pub diagnostics: DiagnosticsHandle,
}

pub fn gateway(base_url: &str, timeout: Duration, cap_micro: u64, retry: RetryPolicy) -> Harness {
    let provider = OpenAiProvider::with_loopback_base_url_for_tests(key(), base_url)
        .expect("loopback base URL")
        .with_timeout(timeout);
    let diagnostics = provider.diagnostics();
    let sleeps = Arc::new(Recorder::default());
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
    .with_sleeper(sleeps.clone());
    Harness {
        gateway,
        sleeps,
        sink,
        diagnostics,
    }
}

/// A gateway with a 30-second limit, a budget of $10 and the default retry policy.
pub fn default_gateway(base_url: &str) -> Harness {
    gateway(
        base_url,
        Duration::from_secs(30),
        10_000_000,
        RetryPolicy::default(),
    )
}

/// A retry policy that makes one attempt.
pub fn one_attempt() -> RetryPolicy {
    RetryPolicy {
        max_attempts: 1,
        ..RetryPolicy::default()
    }
}

/// The error of a call that failed with a provider error, and its attempt count.
pub fn provider_error(result: Result<Completion, CallError>) -> (ProviderError, u32) {
    match result {
        Err(CallError::Provider {
            error, attempts, ..
        }) => (error, attempts),
        other => panic!("expected a provider error, got {other:?}"),
    }
}

/// The charge in micro-dollars of the last outcome the log holds.
pub fn last_cost(sink: &MemorySink) -> u64 {
    sink.entries()
        .last()
        .expect("an outcome is logged")
        .cost
        .micro_dollars()
}
