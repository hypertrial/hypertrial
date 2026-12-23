//! The Claude provider against a local stub server: request shape, error classes, retries, timeouts, malformed and
//! truncated replies, and redaction. Every test is offline.

mod support;

use hypertrial_contracts::{Cost, Digest, RecordId};
use hypertrial_model::{
    AllowRule, CallError, ClaudeProvider, Completion, Gateway, LogEvent, MemorySink, Outcome,
    PriceTable, Provider, ProviderError, RequestId, RetryPolicy, TransferEntry, Usage,
};
use serde_json::json;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use support::{
    FAKE_KEY, GOLDEN_BODY, Recorder, Reply, Stub, assert_jittered, closed_base_url, event,
    haiku_answer, key, request, secs, stream_of,
};

/// A gateway over the Claude provider at `base_url`, with a generous budget, an allow rule for the request's
/// inclusion, and a recording sleeper. Returns the sleeper and the sink so tests can inspect them.
fn gateway(base_url: &str) -> (Gateway, Arc<Recorder>, Arc<MemorySink>) {
    gateway_with_timeout(base_url, Duration::from_secs(30))
}

fn gateway_with_timeout(
    base_url: &str,
    timeout: Duration,
) -> (Gateway, Arc<Recorder>, Arc<MemorySink>) {
    let provider = ClaudeProvider::with_loopback_base_url_for_tests(key(), base_url)
        .expect("loopback base URL")
        .with_timeout(timeout);
    let sleeper = Arc::new(Recorder::default());
    let sink = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(1_000_000),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log")
    .with_sleeper(sleeper.clone());
    (gateway, sleeper, sink)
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

#[test]
fn request_body_matches_the_golden_bytes_and_headers_are_sent() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 100, 20)]);
    let (gateway, _, _) = gateway(&stub.base_url);
    gateway.call(&request()).expect("the answer completes");

    let received = stub.received();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].path, "/v1/messages");
    assert_eq!(
        String::from_utf8(received[0].body.clone()).unwrap(),
        GOLDEN_BODY
    );
    assert_eq!(received[0].header("x-api-key"), Some(FAKE_KEY));
    assert_eq!(received[0].header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(received[0].header("content-type"), Some("application/json"));
}

#[test]
fn encoding_is_deterministic() {
    let provider = ClaudeProvider::new(key());
    let first = provider.encode(&request()).expect("encodes");
    let second = provider.encode(&request()).expect("encodes");
    assert_eq!(first, second);
    assert_eq!(String::from_utf8(first).unwrap(), GOLDEN_BODY);
}

#[test]
fn a_success_reply_is_parsed_with_usage_request_id_and_digest() {
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 100, 20)]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let completion = gateway.call(&request()).expect("completes");

    assert_eq!(completion.response.text, "{\"answer\": true}");
    assert_eq!(
        completion.response.json,
        Some(serde_json::json!({"answer": true}))
    );
    assert_eq!(
        completion.response.usage,
        Usage {
            input_tokens: 100,
            output_tokens: 20,
            ..Usage::default()
        }
    );
    assert_eq!(
        completion
            .response
            .provider_request_id
            .as_ref()
            .map(RequestId::as_str),
        Some("req_test_123")
    );
    assert_eq!(completion.response.message_id, "msg_01");
    // 100 input tokens at $0.10 per million, plus 20 output tokens at $0.50 per million: exactly 20 micro-dollars.
    assert_eq!(completion.cost.micro_dollars(), 20);
    assert_eq!(completion.attempts, 1);
    assert!(completion.waits.is_empty());
    assert_eq!(sink.entries().len(), 1);
}

#[test]
fn status_codes_map_to_their_error_classes() {
    type IsClass = fn(&ProviderError) -> bool;
    let cases: Vec<(u16, IsClass)> = vec![
        (400, |e| {
            matches!(
                e,
                ProviderError::InvalidRequest {
                    status: Some(400),
                    ..
                }
            )
        }),
        (404, |e| {
            matches!(
                e,
                ProviderError::InvalidRequest {
                    status: Some(404),
                    ..
                }
            )
        }),
        (413, |e| {
            matches!(
                e,
                ProviderError::InvalidRequest {
                    status: Some(413),
                    ..
                }
            )
        }),
        (422, |e| {
            matches!(
                e,
                ProviderError::InvalidRequest {
                    status: Some(422),
                    ..
                }
            )
        }),
        (401, |e| {
            matches!(e, ProviderError::Auth { status: 401, .. })
        }),
        (403, |e| {
            matches!(e, ProviderError::Auth { status: 403, .. })
        }),
        (503, |e| matches!(e, ProviderError::Overloaded { .. })),
        (529, |e| matches!(e, ProviderError::Overloaded { .. })),
        (500, |e| matches!(e, ProviderError::Api { status: 500, .. })),
        (502, |e| matches!(e, ProviderError::Api { status: 502, .. })),
        (418, |e| matches!(e, ProviderError::Api { status: 418, .. })),
    ];
    for (status, is_class) in cases {
        let body = r#"{"type":"error","error":{"type":"x","message":"nope"}}"#;
        // Overload is retried up to the attempt limit, so it needs one scripted reply per attempt.
        let retried = status == 503 || status == 529;
        let replies = (0..if retried { 4 } else { 1 })
            .map(|_| Reply::json(status, body))
            .collect();
        let stub = Stub::start(replies);
        let (gateway, _, _) = gateway(&stub.base_url);
        let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
        assert!(is_class(&error), "status {status} gave {error:?}");
        assert_eq!(
            attempts,
            if retried { 4 } else { 1 },
            "status {status} attempts"
        );
    }
}

#[test]
fn the_provider_message_is_carried_in_the_error() {
    let stub = Stub::start(vec![Reply::json(
        400,
        r#"{"error":{"message":"max_tokens: too large"}}"#,
    )]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::InvalidRequest {
            status: Some(400),
            message: "max_tokens: too large".to_owned()
        }
    );
}

#[test]
fn an_invalid_request_is_never_retried() {
    let stub = Stub::start(vec![
        Reply::json(400, r#"{"error":{"message":"bad"}}"#),
        haiku_answer("{\"answer\": true}", 1, 1),
    ]);
    let (gateway, sleeper, _) = gateway(&stub.base_url);
    let (_, attempts, waits) = expect_provider_error(gateway.call(&request()));
    assert_eq!(attempts, 1);
    assert!(waits.is_empty());
    assert!(sleeper.sleeps().is_empty());
    assert_eq!(stub.received().len(), 1, "no second attempt was sent");
}

#[test]
fn rate_limit_honours_retry_after_then_succeeds() {
    let stub = Stub::start(vec![
        Reply::status_with(
            429,
            r#"{"error":{"message":"slow down"}}"#,
            &[("retry-after", "2")],
        ),
        haiku_answer("{\"answer\": false}", 10, 5),
    ]);
    let (gateway, sleeper, sink) = gateway(&stub.base_url);
    let completion = gateway.call(&request()).expect("the retry succeeds");
    assert_eq!(completion.attempts, 2);
    assert_eq!(completion.waits, vec![secs(2)]);
    assert_eq!(sleeper.sleeps(), vec![secs(2)]);
    assert_eq!(stub.received().len(), 2);

    let entries = sink.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].attempt, 1);
    assert_eq!(entries[1].attempt, 2);
    assert_eq!(entries[1].wait_before_ms, 2000);
}

#[test]
fn a_retry_after_longer_than_the_cap_ends_the_call_without_waiting() {
    let stub = Stub::start(vec![
        Reply::status_with(
            429,
            r#"{"error":{"message":"later"}}"#,
            &[("retry-after", "3600")],
        ),
        haiku_answer("{\"answer\": true}", 1, 1),
    ]);
    let (gateway, sleeper, _) = gateway(&stub.base_url);
    let (error, attempts, waits) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::RateLimited {
            retry_after: Some(secs(3600)),
            message: "later".to_owned()
        }
    );
    assert_eq!(attempts, 1);
    assert!(waits.is_empty());
    assert!(sleeper.sleeps().is_empty());
}

#[test]
fn overload_backs_off_exponentially_and_stops_at_the_attempt_limit() {
    let stub = Stub::start(vec![
        Reply::json(529, r#"{"error":{"message":"busy"}}"#),
        Reply::json(529, r#"{"error":{"message":"busy"}}"#),
        Reply::json(529, r#"{"error":{"message":"busy"}}"#),
        Reply::json(529, r#"{"error":{"message":"busy"}}"#),
        haiku_answer("{\"answer\": true}", 1, 1),
    ]);
    let (gateway, sleeper, _) = gateway(&stub.base_url);
    let (error, attempts, waits) = expect_provider_error(gateway.call(&request()));
    assert!(matches!(error, ProviderError::Overloaded { .. }));
    assert_eq!(attempts, 4, "the policy allows four attempts");
    assert_jittered(&waits, &[secs(1), secs(2), secs(4)]);
    assert_eq!(sleeper.sleeps(), waits);
    assert_eq!(
        stub.received().len(),
        4,
        "the fifth scripted reply was never requested"
    );
}

#[test]
fn a_custom_retry_policy_is_respected() {
    let stub = Stub::start(vec![Reply::json(529, "{}"), Reply::json(529, "{}")]);
    let provider =
        ClaudeProvider::with_loopback_base_url_for_tests(key(), &stub.base_url).expect("loopback");
    let sleeper = Arc::new(Recorder::default());
    let gateway = Gateway::new(
        Box::new(provider),
        Arc::new(PriceTable::builtin().unwrap()),
        Cost::from_micro_dollars(1_000_000),
        AllowRule::with_globs(&["src/**"]).unwrap(),
        Arc::new(MemorySink::new()),
        &[],
    )
    .expect("a new log")
    .with_retry(RetryPolicy {
        max_attempts: 2,
        ..RetryPolicy::default()
    })
    .with_sleeper(sleeper.clone());
    let (_, attempts, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(attempts, 2);
    assert_jittered(&sleeper.sleeps(), &[secs(1)]);
}

#[test]
fn a_refused_connection_is_retried_as_before_send() {
    let base = closed_base_url();
    let (gateway, sleeper, _) = gateway(&base);
    let (error, attempts, waits) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(
            error,
            ProviderError::Transport {
                before_send: true,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(attempts, 4);
    assert_jittered(&waits, &[secs(1), secs(2), secs(4)]);
    assert_eq!(sleeper.sleeps().len(), 3);
}

#[test]
fn a_slow_reply_times_out_and_is_not_retried() {
    let stub = Stub::start(vec![
        haiku_answer("{\"answer\": true}", 1, 1).delayed(Duration::from_secs(3)),
    ]);
    let (gateway, sleeper, _) = gateway_with_timeout(&stub.base_url, Duration::from_millis(300));
    let (error, attempts, waits) = expect_provider_error(gateway.call(&request()));
    assert_eq!(error, ProviderError::Timeout);
    assert_eq!(attempts, 1);
    assert!(waits.is_empty());
    assert!(sleeper.sleeps().is_empty());
}

#[test]
fn a_refusal_reply_is_refused_and_keeps_its_usage() {
    let body = r#"{"id":"msg_r","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[],"stop_reason":"refusal","usage":{"input_tokens":50,"output_tokens":3}}"#;
    let stub = Stub::start(vec![Reply::message_with(body, &[])]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Refused {
            usage: Some(Usage {
                input_tokens: 50,
                output_tokens: 3,
                ..Usage::default()
            }),
            model: Some("claude-haiku-5-5".to_owned()),
        }
    );
    assert_eq!(attempts, 1);
    // The refused reply was billed: 50 input at $0.10 and 3 output at $0.50 per million is 6.5 micro-dollars, rounded up.
    assert_eq!(sink.entries()[0].cost.micro_dollars(), 7);
}

#[test]
fn a_reply_that_hits_the_output_limit_is_truncated() {
    let body = r#"{"id":"msg_t","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\""}],"stop_reason":"max_tokens","usage":{"input_tokens":5,"output_tokens":256}}"#;
    let stub = Stub::start(vec![Reply::message_with(body, &[])]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Truncated { usage: Some(_), .. }),
        "{error:?}"
    );
}

#[test]
fn malformed_replies_are_errors_and_never_successes() {
    let ok_usage = r#""usage":{"input_tokens":5,"output_tokens":5}"#;
    let cases: Vec<String> = vec![
        "not json at all".to_owned(),
        "[1,2,3]".to_owned(),
        format!(r#"{{"id":"m","type":"error","model":"claude-haiku-5-5","content":[{{"type":"text","text":"{{}}"}}],"stop_reason":"end_turn",{ok_usage}}}"#),
        format!(r#"{{"id":"m","type":"message","model":"claude-haiku-5-5","content":[{{"type":"tool_use","id":"t","name":"x","input":{{}}}}],"stop_reason":"end_turn",{ok_usage}}}"#),
        format!(r#"{{"id":"m","type":"message","model":"claude-haiku-5-5","content":[],"stop_reason":"end_turn",{ok_usage}}}"#),
        format!(r#"{{"id":"m","type":"message","model":"claude-sonnet-5-5","content":[{{"type":"text","text":"{{}}"}}],"stop_reason":"end_turn",{ok_usage}}}"#),
        format!(r#"{{"id":"m","type":"message","model":"claude-haiku-5-5","content":[{{"type":"text","text":"{{}}"}}],"stop_reason":"stop_sequence",{ok_usage}}}"#),
        r#"{"id":"m","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"{}"}],"stop_reason":"end_turn"}"#.to_owned(),
        r#"{"id":"m","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"{}"}],"stop_reason":"end_turn","usage":{"input_tokens":1.5,"output_tokens":1}}"#.to_owned(),
        r#"{"id":"m","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"this is not json"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}"#.to_owned(),
    ];
    for body in cases {
        // A body that is a message is streamed as one; any other body is sent as the stream it is.
        let reply = if body.starts_with('{') {
            Reply::message_with(&body, &[])
        } else {
            Reply::stream(&body)
        };
        let stub = Stub::start(vec![reply]);
        let (gateway, _, _) = gateway(&stub.base_url);
        let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
        assert!(
            matches!(error, ProviderError::Malformed { .. }),
            "{body} gave {error:?}"
        );
        assert_eq!(attempts, 1, "a malformed reply is not retried: {body}");
    }
}

/// The reservation the first intent of a sink recorded.
fn reserved(sink: &MemorySink) -> Cost {
    sink.events()
        .iter()
        .find_map(|event| match event {
            LogEvent::Intent(intent) => Some(intent.reserved),
            _ => None,
        })
        .expect("the call wrote an intent")
}

#[test]
fn a_reply_that_repeats_a_key_is_refused_and_charged_as_the_strict_rule_allows() {
    // A repeated key in the reply itself: its usage is not read, so the attempt is charged its worst case.
    // The repeated key is in the message_start data, which is refused before any count is read.
    let top = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"id\":\"m2\"}}\n\n";
    let stub = Stub::start(vec![Reply::stream(top)]);
    let (top_level, _, sink) = gateway(&stub.base_url);
    let (error, attempts, _) = expect_provider_error(top_level.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply repeats an object key",
            usage: None,
            model: None,
        }
    );
    assert_eq!(attempts, 1, "a refused reply is not retried");
    assert_eq!(sink.entries()[0].cost, reserved(&sink));

    // A repeated key in the structured answer: the reply's usage is read, so the attempt is charged that usage, the same
    // as a valid answer with that usage.
    let valid_stub = Stub::start(vec![haiku_answer(r#"{"answer":true}"#, 5, 5)]);
    let (valid, _, _) = gateway(&valid_stub.base_url);
    let valid_cost = valid
        .call(&request())
        .expect("a valid answer completes")
        .cost;

    let repeated_stub = Stub::start(vec![haiku_answer(
        r#"{"answer":true,"answer":false}"#,
        5,
        5,
    )]);
    let (repeated, _, sink) = gateway(&repeated_stub.base_url);
    let (error, attempts, _) = expect_provider_error(repeated.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the structured answer repeats an object key",
            usage: Some(Usage {
                input_tokens: 5,
                output_tokens: 5,
                ..Usage::default()
            }),
            model: Some("claude-haiku-5-5".to_owned()),
        }
    );
    assert_eq!(attempts, 1);
    assert_eq!(sink.entries()[0].cost, valid_cost);
}

#[test]
fn a_structured_answer_nested_past_the_bound_is_malformed() {
    let deep = format!("{}0{}", "[".repeat(65), "]".repeat(65));
    let stub = Stub::start(vec![haiku_answer(&deep, 5, 5)]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(
            error,
            ProviderError::Malformed {
                reason: "the structured answer nests too deeply",
                usage: Some(_),
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn a_reply_reporting_more_tokens_than_allowed_exhausts_the_budget_and_returns_the_answer() {
    // 9999 output tokens against a limit of 256 is a bound violation: the actual cost is charged and recorded, the
    // answer is returned with the error, and the budget stops further reservations.
    let stub = Stub::start(vec![haiku_answer("{\"answer\": true}", 100, 9999)]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    match gateway.call(&request()) {
        Err(CallError::BoundExceeded {
            actual, completion, ..
        }) => {
            // 100 input at $0.10 and 9999 output at $0.50 per million: 10 + 4999.5, rounded up to 5010 micro-dollars.
            assert_eq!(actual.micro_dollars(), 5010);
            let completion = completion.expect("an answer came back");
            assert_eq!(completion.response.usage.output_tokens, 9999);
        }
        other => panic!("expected a bound violation, got {other:?}"),
    }
    assert_eq!(sink.entries()[0].cost.micro_dollars(), 5010);
    assert_eq!(sink.entries()[0].outcome, Outcome::BoundExceeded);
    let mut next = request();
    next.call_id = RecordId::new("call-2").expect("id");
    assert!(matches!(gateway.call(&next), Err(CallError::OverBudget(_))));
}

#[test]
fn a_truncated_body_is_malformed_not_a_success() {
    // The headers promise 500 bytes; the server sends a few and closes.
    let stub = Stub::start(vec![Reply::raw(
        b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\nConnection: close\r\n\r\n{\"id\":",
    )]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    assert_eq!(attempts, 1);
}

#[test]
fn the_key_never_appears_in_any_error_text_even_when_the_provider_echoes_it() {
    let echo = format!(
        r#"{{"error":{{"message":"invalid key {FAKE_KEY} and also sk-ant-other-SECRET-VALUE-0123456789"}}}}"#
    );
    let stub = Stub::start(vec![Reply::json(401, &echo)]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let result = gateway.call(&request());
    let rendered = format!("{result:?}");
    let (error, _, _) = expect_provider_error(result);
    let shown = format!("{error} {error:?}");
    for text in [&rendered, &shown] {
        assert!(!text.contains(FAKE_KEY), "key leaked: {text}");
        assert!(
            !text.contains("SECRET-VALUE"),
            "key-shaped text leaked: {text}"
        );
    }
    // An error body that echoes the key is replaced by the fixed text "invalid", not scrubbed.
    assert!(shown.contains("invalid"), "{shown}");
    let log = format!("{:?}", sink.entries());
    assert!(!log.contains(FAKE_KEY));
    // The key was really sent: the test is not vacuous.
    assert_eq!(stub.received()[0].header("x-api-key"), Some(FAKE_KEY));
}

#[test]
fn the_key_never_appears_in_any_error_literal_or_escaped_whatever_the_body_shape() {
    // The key as the provider might write it: literally, or with its first letter as a JSON escape. Both decode to the key.
    let escaped = format!("\\u0073{}", &FAKE_KEY[1..]);
    for key_form in [FAKE_KEY.to_owned(), escaped.clone()] {
        for status in [200_u16, 400, 500] {
            // 0: a valid body that carries the key in a decoded string. 1: a repeated key. 2: trailing text.
            let valid = format!(
                r#"{{"id":"msg_1","type":"message","model":"claude-haiku-5-5","content":[{{"type":"text","text":"{{\"answer\":true}}"}}],"stop_reason":"end_turn","usage":{{"input_tokens":5,"output_tokens":5}},"extra":"{key_form}"}}"#
            );
            let error_valid = format!(r#"{{"error":{{"message":"invalid key {key_form}"}}}}"#);
            // A 200 is a stream: 0 a message with the key in a decoded string, 1 a repeated key in the message start, 2 a
            // ping that carries the key. The other statuses are JSON error bodies: 0 valid, 1 a repeated key, 2 trailing text.
            let replies = if status == 200 {
                [
                    Reply::message_with(&valid, &[]),
                    Reply::stream(&format!(
                        "event: message_start\ndata: {{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_0\",\"id\":\"msg_1\",\"extra\":\"{key_form}\"}}}}\n\n"
                    )),
                    Reply::stream(&format!(
                        "{}event: ping\ndata: {{\"type\":\"ping\",\"x\":\"{key_form}\"}}\n\n",
                        stream_of(&valid)
                    )),
                ]
            } else {
                [
                    Reply::json(status, &error_valid),
                    Reply::json(
                        status,
                        &format!(
                            r#"{{"error":{{"message":"x"}},"error":{{"message":"invalid key {key_form}"}}}}"#
                        ),
                    ),
                    Reply::json(status, &format!("{error_valid} {key_form}")),
                ]
            };
            for (shape, reply) in replies.into_iter().enumerate() {
                let label = format!("status {status}, shape {shape}, key {key_form}");
                let stub = Stub::start(vec![reply]);
                let (gateway, _, sink) = gateway(&stub.base_url);
                let result = gateway.call(&request());
                let rendered = format!("{result:?}");
                let (error, _, _) = expect_provider_error(result);
                let shown = format!("{error} {error:?}");
                let log = format!(
                    "{:?} {}",
                    sink.events(),
                    serde_json::to_string(&sink.events()).expect("the log serializes")
                );
                for text in [&rendered, &shown, &log] {
                    assert!(!text.contains(FAKE_KEY), "{label}: the key leaked: {text}");
                    assert!(
                        !text.contains(&escaped),
                        "{label}: the escaped key leaked: {text}"
                    );
                }
                // The key was really sent, so the test is not vacuous.
                assert_eq!(
                    stub.received()[0].header("x-api-key"),
                    Some(FAKE_KEY),
                    "{label}"
                );
                // A body that cannot be read says so with its status and echoes none of its text. A body with the literal key
                // is replaced by `invalid` before that check, which is also safe.
                if status != 200 && shape != 0 {
                    assert!(
                        shown.contains("cannot be read") || shown.contains("invalid"),
                        "{label}: {shown}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_redirect_is_not_followed_so_the_key_is_not_resent() {
    let stub = Stub::start(vec![Reply::status_with(
        302,
        "",
        &[("location", "http://127.0.0.1:1/elsewhere")],
    )]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Api { status: 302, .. }),
        "{error:?}"
    );
    assert_eq!(attempts, 1);
    assert_eq!(stub.received().len(), 1);
}

#[test]
fn the_test_constructor_accepts_only_loopback_origins() {
    for url in [
        "http://127.0.0.1:9000",
        "http://localhost",
        "http://[::1]:9000",
        "HTTP://LOCALHOST:8080/",
    ] {
        assert!(
            ClaudeProvider::with_loopback_base_url_for_tests(key(), url).is_ok(),
            "{url} should be accepted"
        );
    }
    for url in [
        "http://example.com",
        "http://10.0.0.5:8080",
        "https://proxy.example.com/anthropic/",
        "http://localhost:8080@evil.com",
        "http://localhost.evil.com",
        "http://127.0.0.1.evil.com:9000",
        "http://localhost/path",
        "http://localhost?x=1",
        "http://localhost.",
        "ftp://127.0.0.1",
    ] {
        assert!(
            ClaudeProvider::with_loopback_base_url_for_tests(key(), url).is_err(),
            "{url} should be refused"
        );
    }
}

#[test]
fn the_provider_debug_output_does_not_show_the_key() {
    let provider =
        ClaudeProvider::with_loopback_base_url_for_tests(key(), "http://127.0.0.1:9000").unwrap();
    let debug = format!("{provider:?}");
    assert!(!debug.contains(FAKE_KEY));
    assert!(debug.contains("ApiKey(<redacted>)"));
}

#[test]
fn the_provider_name_is_anthropic() {
    assert_eq!(ClaudeProvider::new(key()).name(), "anthropic");
}

#[test]
fn the_provider_is_shareable_across_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ClaudeProvider>();
}

/// A gateway over `base_url` with one attempt, so a transport failure is not retried. Returns the sink, for the log.
fn single_attempt(base_url: &str) -> (Gateway, Arc<MemorySink>) {
    let provider = ClaudeProvider::with_loopback_base_url_for_tests(key(), base_url)
        .expect("loopback or .invalid base URL");
    let sink = Arc::new(MemorySink::new());
    let gateway = Gateway::new(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(1_000_000),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        sink.clone(),
        &[],
    )
    .expect("a new log")
    .with_retry(RetryPolicy {
        max_attempts: 1,
        ..RetryPolicy::default()
    })
    .with_sleeper(Arc::new(Recorder::default()));
    (gateway, sink)
}

/// The error of one call on a single attempt, its charge, and the worst case the gateway priced for the request.
fn single_attempt_failure(base_url: &str) -> (ProviderError, u32, Cost, Cost) {
    let (gateway, _) = single_attempt(base_url);
    let req = request();
    let worst = gateway.worst_case(&req).expect("the request is priced");
    match gateway.call(&req) {
        Err(CallError::Provider {
            error,
            attempts,
            cost,
            ..
        }) => (error, attempts, cost, worst),
        other => panic!("expected a provider error, got {other:?}"),
    }
}

#[test]
fn a_refused_connection_names_its_phrase_and_is_charged_nothing() {
    let (error, attempts, cost, _) = single_attempt_failure(&closed_base_url());
    assert_eq!(
        error,
        ProviderError::Transport {
            before_send: true,
            message: "the connection was refused",
        }
    );
    assert_eq!(attempts, 1);
    assert_eq!(
        cost.micro_dollars(),
        0,
        "a refused connection sends nothing"
    );
}

#[test]
#[ignore = "uses the system resolver for api.invalid: run with --ignored only where that name does not resolve"]
fn a_name_that_does_not_resolve_names_its_phrase_and_is_charged_nothing() {
    // `.invalid` is reserved (RFC 2606) and should not resolve. The mapping is also tested without DNS, in the unit tests.
    let (error, attempts, cost, _) = single_attempt_failure("https://api.invalid");
    assert_eq!(
        error,
        ProviderError::Transport {
            before_send: true,
            message: "the name could not be resolved",
        }
    );
    assert_eq!(attempts, 1);
    assert_eq!(
        cost.micro_dollars(),
        0,
        "a name that does not resolve sends nothing"
    );
}

#[test]
fn a_connection_closed_after_the_request_is_read_names_its_phrase_and_is_charged_the_worst_case() {
    // The stub reads the whole request, then closes without a reply.
    let stub = Stub::start(vec![Reply::raw(b"")]);
    let (error, attempts, cost, worst) = single_attempt_failure(&stub.base_url);
    assert_eq!(stub.received().len(), 1, "the request was read");
    assert_eq!(
        error,
        ProviderError::Transport {
            before_send: false,
            message: "the connection was reset or closed",
        },
        "{error:?}"
    );
    assert_eq!(attempts, 1);
    assert_eq!(
        cost.micro_dollars(),
        worst.micro_dollars(),
        "a sent request is charged"
    );
}

/// A plaintext server that reads the client's first bytes, the TLS hello, and answers them with an HTTP reply.
fn plaintext_server_base_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
    let address = listener.local_addr().expect("local address");
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut hello = [0_u8; 4096];
            let _ = stream.read(&mut hello);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
            let _ = stream.shutdown(Shutdown::Both);
        }
    });
    format!("https://{address}")
}

#[test]
fn a_tls_handshake_with_a_plaintext_server_names_its_phrase_and_is_charged_the_worst_case() {
    let https = plaintext_server_base_url();
    let (error, attempts, cost, worst) = single_attempt_failure(&https);
    assert_eq!(
        error,
        ProviderError::Transport {
            before_send: false,
            message: "the TLS handshake failed",
        },
        "{error:?}"
    );
    assert_eq!(attempts, 1);
    assert_eq!(cost.micro_dollars(), worst.micro_dollars());
}

/// A reply with the request id header a provider sends with it.
fn reply_with_id(status: u16, body: &str) -> Reply {
    Reply::status_with(status, body, &[("request-id", "req_test_456")])
}

/// The streamed reply to the message `body`, with the request id a provider sends with it. Returns the reply and its
/// event stream, which is the body the log's digest and length are of.
fn streamed_with_id(body: &str) -> (Reply, String) {
    let events = stream_of(body);
    (
        Reply::stream_with(&events, &[("request-id", "req_test_456")]),
        events,
    )
}

/// The one outcome entry a call that made one attempt wrote.
fn sole_entry(sink: &MemorySink) -> TransferEntry {
    let mut entries = sink.entries();
    assert_eq!(entries.len(), 1, "{entries:?}");
    entries.remove(0)
}

/// The entry records the reply's request id, and the digest and length of its body as received.
fn assert_reply_facts(entry: &TransferEntry, body: &str) {
    assert_eq!(entry.provider_request_id.as_deref(), Some("req_test_456"));
    assert_eq!(
        entry.response_digest,
        Some(Digest::of_bytes(body.as_bytes()))
    );
    assert_eq!(
        entry.response_bytes,
        Some(u64::try_from(body.len()).expect("a body length fits"))
    );
}

#[test]
fn an_accepted_reply_logs_its_request_id_digest_and_length() {
    let body = r#"{"id":"msg_01","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\": true}"}],"stop_reason":"end_turn","usage":{"input_tokens":100,"output_tokens":20}}"#;
    let (reply, events) = streamed_with_id(body);
    let stub = Stub::start(vec![reply]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let completion = gateway.call(&request()).expect("completes");
    let entry = sole_entry(&sink);
    assert_eq!(entry.outcome, Outcome::Succeeded);
    assert_reply_facts(&entry, &events);
    assert_eq!(
        entry.response_digest,
        Some(completion.response.response_digest)
    );
}

#[test]
fn a_refused_reply_logs_its_request_id_digest_and_length() {
    let body = r#"{"id":"msg_r","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[],"stop_reason":"refusal","usage":{"input_tokens":50,"output_tokens":3}}"#;
    let (reply, events) = streamed_with_id(body);
    let stub = Stub::start(vec![reply]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(matches!(error, ProviderError::Refused { .. }), "{error:?}");
    assert_reply_facts(&sole_entry(&sink), &events);
}

#[test]
fn a_truncated_reply_logs_its_request_id_digest_and_length() {
    let body = r#"{"id":"msg_t","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\""}],"stop_reason":"max_tokens","usage":{"input_tokens":5,"output_tokens":256}}"#;
    let (reply, events) = streamed_with_id(body);
    let stub = Stub::start(vec![reply]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Truncated { .. }),
        "{error:?}"
    );
    assert_reply_facts(&sole_entry(&sink), &events);
}

#[test]
fn a_malformed_reply_logs_its_request_id_digest_and_length() {
    let body = "not json at all";
    let stub = Stub::start(vec![Reply::stream_with(
        body,
        &[("request-id", "req_test_456")],
    )]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { .. }),
        "{error:?}"
    );
    assert_reply_facts(&sole_entry(&sink), body);
}

#[test]
fn a_reply_that_breaks_the_schema_logs_its_facts_but_not_its_text() {
    // The schema wants a boolean answer. The gateway refuses the reply after the read, and the log keeps the digest and
    // length of the body, never its text.
    let body = serde_json::json!({
        "id": "msg_s",
        "type": "message",
        "role": "assistant",
        "model": "claude-haiku-5-5",
        "content": [{"type": "text", "text": "{\"answer\": \"marker-not-a-boolean\"}"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 10, "output_tokens": 5}
    })
    .to_string();
    let (reply, events) = streamed_with_id(&body);
    let stub = Stub::start(vec![reply]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { .. }),
        "{error:?}"
    );
    let entry = sole_entry(&sink);
    assert_reply_facts(&entry, &events);
    let line = serde_json::to_string(&LogEvent::Outcome(entry)).expect("encodes");
    assert!(!line.contains("marker-not-a-boolean"), "{line}");
}

#[test]
fn an_error_status_reply_logs_its_request_id_digest_and_length() {
    let cases = [
        (
            400,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"bad field"}}"#,
        ),
        (
            429,
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#,
        ),
        (
            500,
            r#"{"type":"error","error":{"type":"api_error","message":"internal"}}"#,
        ),
    ];
    for (status, body) in cases {
        let stub = Stub::start(vec![reply_with_id(status, body)]);
        let (gateway, sink) = single_attempt(&stub.base_url);
        expect_provider_error(gateway.call(&request()));
        assert_reply_facts(&sole_entry(&sink), body);
    }
}

#[test]
fn a_body_cut_short_logs_the_request_id_and_the_bytes_received() {
    // The headers promise 500 bytes and carry a request id; the server sends six body bytes and closes.
    let stub = Stub::start(vec![Reply::raw(
        b"HTTP/1.1 200 OK\r\nrequest-id: req_test_456\r\nContent-Length: 500\r\nConnection: close\r\n\r\n{\"id\":",
    )]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    let entry = sole_entry(&sink);
    assert_eq!(entry.provider_request_id.as_deref(), Some("req_test_456"));
    assert_eq!(entry.response_digest, Some(Digest::of_bytes(b"{\"id\":")));
    assert_eq!(entry.response_bytes, Some(6));
}

#[test]
fn a_transport_failure_with_no_response_logs_no_reply_facts() {
    let (gateway, sink) = single_attempt(&closed_base_url());
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Transport { .. }),
        "{error:?}"
    );
    let entry = sole_entry(&sink);
    assert_eq!(entry.provider_request_id, None);
    assert_eq!(entry.response_digest, None);
    assert_eq!(entry.response_bytes, None);
}

#[test]
fn a_timeout_after_the_headers_logs_the_request_id_and_the_bytes_received() {
    // The headers and six body bytes arrive, then the server stalls past the client's time limit.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nrequest-id: req_test_456\r\nContent-Length: 500\r\nConnection: close\r\n\r\n{\"id\":",
            );
            let _ = stream.flush();
            thread::sleep(Duration::from_secs(2));
        }
    });
    let (gateway, _, sink) =
        gateway_with_timeout(&format!("http://{address}"), Duration::from_millis(300));
    let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(error, ProviderError::Timeout);
    assert_eq!(attempts, 1);
    let entry = sole_entry(&sink);
    assert_eq!(entry.provider_request_id.as_deref(), Some("req_test_456"));
    assert_eq!(entry.response_digest, Some(Digest::of_bytes(b"{\"id\":")));
    assert_eq!(entry.response_bytes, Some(6));
}

#[test]
fn each_attempt_of_a_retried_call_logs_its_own_reply_facts() {
    let limited = r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#;
    let answer = r#"{"id":"msg_01","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\": true}"}],"stop_reason":"end_turn","usage":{"input_tokens":100,"output_tokens":20}}"#;
    let stub = Stub::start(vec![
        Reply::status_with(
            429,
            limited,
            &[("request-id", "req_first"), ("retry-after", "0")],
        ),
        Reply::message_with(answer, &[("request-id", "req_second")]),
    ]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    gateway
        .call(&request())
        .expect("the second attempt answers");
    let entries = sink.entries();
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_eq!(entries[0].attempt, 1);
    assert_eq!(entries[0].provider_request_id.as_deref(), Some("req_first"));
    assert_eq!(
        entries[0].response_digest,
        Some(Digest::of_bytes(limited.as_bytes()))
    );
    assert_eq!(entries[1].attempt, 2);
    assert_eq!(
        entries[1].provider_request_id.as_deref(),
        Some("req_second")
    );
    assert_eq!(
        entries[1].response_digest,
        Some(Digest::of_bytes(stream_of(answer).as_bytes()))
    );
}

#[test]
fn a_reply_over_its_bound_logs_its_reply_facts() {
    let body = r#"{"id":"msg_01","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\": true}"}],"stop_reason":"end_turn","usage":{"input_tokens":100,"output_tokens":9999}}"#;
    let (reply, events) = streamed_with_id(body);
    let stub = Stub::start(vec![reply]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    assert!(
        matches!(
            gateway.call(&request()),
            Err(CallError::BoundExceeded { .. })
        ),
        "a reply over its bound is a bound violation"
    );
    let entry = sole_entry(&sink);
    assert_eq!(entry.outcome, Outcome::BoundExceeded);
    assert_reply_facts(&entry, &events);
}

#[test]
fn every_status_the_provider_answers_with_logs_its_reply_facts() {
    let body = r#"{"type":"error","error":{"type":"api_error","message":"no"}}"#;
    for status in [401, 403, 413, 422, 503, 529] {
        let stub = Stub::start(vec![reply_with_id(status, body)]);
        let (gateway, sink) = single_attempt(&stub.base_url);
        let (error, _, _) = expect_provider_error(gateway.call(&request()));
        assert!(
            !matches!(error, ProviderError::Transport { .. }),
            "status {status}: {error:?}"
        );
        assert_reply_facts(&sole_entry(&sink), body);
    }
}

#[test]
fn a_body_over_the_read_limit_keeps_its_classification_and_the_bytes_up_to_the_limit() {
    // The read keeps exactly the limit's worth of bytes, then fails. The classification is the same as before the facts.
    const LIMIT: usize = 8 * 1024 * 1024;
    let body = "x".repeat(LIMIT + 1);
    let stub = Stub::start(vec![reply_with_id(200, &body)]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply is larger than the limit",
            usage: None,
            model: None,
        }
    );
    let entry = sole_entry(&sink);
    assert_eq!(entry.provider_request_id.as_deref(), Some("req_test_456"));
    assert_eq!(
        entry.response_digest,
        Some(Digest::of_bytes(&body.as_bytes()[..LIMIT]))
    );
    assert_eq!(
        entry.response_bytes,
        Some(u64::try_from(LIMIT).expect("fits"))
    );
}

#[test]
fn a_request_id_that_carries_the_key_is_logged_as_invalid_and_the_key_is_not_logged() {
    let body = r#"{"id":"msg_01","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{"type":"text","text":"{\"answer\": true}"}],"stop_reason":"end_turn","usage":{"input_tokens":100,"output_tokens":20}}"#;
    let id_with_key = format!("req_{FAKE_KEY}");
    let stub = Stub::start(vec![Reply::message_with(
        body,
        &[("request-id", &id_with_key)],
    )]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    gateway.call(&request()).expect("the answer completes");
    let entry = sole_entry(&sink);
    assert_eq!(entry.provider_request_id.as_deref(), Some("invalid"));
    let line = serde_json::to_string(&LogEvent::Outcome(entry)).expect("encodes");
    assert!(!line.contains(FAKE_KEY), "{line}");
}

// Streamed replies: the event stream is read to its end and judged as one message (O98).

/// The first event of a stream: `message_start` with the message and one output token, which the final counts replace.
fn message_start(input: u64) -> String {
    event(
        "message_start",
        &json!({"type": "message_start", "message": {
            "id": "msg_s", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
            "content": [], "stop_reason": null, "stop_sequence": null,
            "usage": {"input_tokens": input, "output_tokens": 1}
        }}),
    )
}

/// The end of a stream: `message_delta` with the stop reason and the final counts, then `message_stop`.
fn message_end(stop: &str, output: u64) -> String {
    event(
        "message_delta",
        &json!({"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": null},
                "usage": {"output_tokens": output}}),
    ) + &event("message_stop", &json!({"type": "message_stop"}))
}

/// A text block at `index` whose text comes in one delta.
fn text_block(index: u64, text: &str) -> String {
    event(
        "content_block_start",
        &json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}),
    ) + &event(
        "content_block_delta",
        &json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": text}}),
    ) + &event(
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": index}),
    )
}

/// The usage a stream that reports `input` and `output` tokens gives.
fn usage_of(input: u64, output: u64) -> Usage {
    Usage {
        input_tokens: input,
        output_tokens: output,
        ..Usage::default()
    }
}

#[test]
fn a_streamed_answer_of_many_deltas_is_one_answer() {
    // The schema allows only `answer`, so the padding after it is whitespace: about 200 deltas of four characters.
    let answer = format!("{{\"answer\": true{}}}", " ".repeat(800));
    let stub = Stub::start(vec![haiku_answer(&answer, 100, 20)]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let completion = gateway
        .call(&request())
        .expect("the streamed answer completes");
    assert_eq!(completion.response.text, answer);
    assert_eq!(completion.response.json, Some(json!({"answer": true})));
    assert_eq!(completion.response.usage, usage_of(100, 20));
}

#[test]
fn a_multibyte_character_and_a_json_escape_split_across_writes_still_parse() {
    let body = r#"{"id":"msg_m","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"caf\u00e9 \ud83d\ude00 \"q\""}],"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":5}}"#;
    let text = "café 😀 \"q\"";
    // Free text, so the answer need not be JSON.
    let mut free = request();
    free.schema = None;
    // The raw characters, with the writes split inside the two-byte é and inside the four-byte emoji.
    let raw = stream_of(body);
    let (accent, emoji) = (raw.find('é').expect("é"), raw.find('😀').expect("emoji"));
    let stub = Stub::start(vec![Reply::stream_in_writes(
        &raw,
        &[accent + 1, emoji + 2],
    )]);
    let (first, _, _) = gateway(&stub.base_url);
    assert_eq!(first.call(&free).expect("completes").response.text, text);
    // The same text with the é written as a JSON escape, split inside the escape.
    let escaped = raw.replace('é', "\\u00e9");
    let at = escaped.find("\\u00e9").expect("the escape");
    let stub = Stub::start(vec![Reply::stream_in_writes(&escaped, &[at + 3])]);
    let (second, _, _) = gateway(&stub.base_url);
    assert_eq!(second.call(&free).expect("completes").response.text, text);
}

#[test]
fn pings_and_an_unknown_event_are_skipped() {
    let events = message_start(10)
        + &event("ping", &json!({"type": "ping"}))
        + &event(
            "future_event",
            &json!({"type": "future_event", "n": [1, 2]}),
        )
        + &text_block(0, "{\"answer\": true}")
        + &event("ping", &json!({"type": "ping"}))
        + &message_end("end_turn", 4)
        + &event("ping", &json!({"type": "ping"}));
    let stub = Stub::start(vec![Reply::stream(&events)]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let completion = gateway.call(&request()).expect("the stream completes");
    assert_eq!(completion.response.text, "{\"answer\": true}");
    assert_eq!(completion.response.usage, usage_of(10, 4));
}

#[test]
fn crlf_line_ends_and_a_charset_give_the_same_reply() {
    let events = stream_of(&haiku_body("{\"answer\": false}", 7, 3));
    let crlf = events.replace('\n', "\r\n");
    let stub = Stub::start(vec![Reply::raw(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nrequest-id: req_test_456\r\nConnection: close\r\n\r\n{crlf}"
        )
        .as_bytes(),
    )]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let completion = gateway.call(&request()).expect("the CRLF stream completes");
    assert_eq!(completion.response.text, "{\"answer\": false}");
    assert_reply_facts(&sole_entry(&sink), &crlf);
}

/// A 200 Messages reply to a Haiku call, as JSON: the answer `text` and the counts. Its stream is `stream_of` of it.
fn haiku_body(text: &str, input: u64, output: u64) -> String {
    json!({
        "id": "msg_01", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
        "content": [{"type": "text", "text": text}], "stop_reason": "end_turn", "stop_sequence": null,
        "usage": {"input_tokens": input, "output_tokens": output}
    })
    .to_string()
}

#[test]
fn an_error_event_is_malformed_before_or_after_message_start_and_charged_the_worst_case() {
    let error = event(
        "error",
        &json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}),
    );
    for events in [error.clone(), message_start(3) + &error] {
        let stub = Stub::start(vec![Reply::stream(&events)]);
        let (gateway, _, sink) = gateway(&stub.base_url);
        let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
        assert_eq!(
            error,
            ProviderError::Malformed {
                reason: "the stream reported an error",
                usage: None,
                model: None,
            }
        );
        assert_eq!(attempts, 1, "an error event is not retried");
        assert_eq!(sink.entries()[0].cost, reserved(&sink));
    }
}

#[test]
fn a_stream_cut_before_message_stop_is_cut_short_and_logs_the_raw_stream_as_read() {
    let events = message_start(7) + &text_block(0, "partial");
    let stub = Stub::start(vec![Reply::stream_with(
        &events,
        &[("request-id", "req_test_456")],
    )]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply was cut short",
            usage: None,
            model: None,
        }
    );
    assert_eq!(attempts, 1);
    let entry = sole_entry(&sink);
    assert_eq!(entry.cost, reserved(&sink), "charged the worst case");
    assert_reply_facts(&entry, &events);
}

#[test]
fn a_stream_cut_in_the_middle_of_an_event_is_cut_short_and_logs_the_bytes_received() {
    let whole = message_start(7) + &text_block(0, "partial") + &message_end("end_turn", 2);
    let cut = whole.find("message_delta").expect("the delta") + 20;
    let received = &whole[..cut];
    let stub = Stub::start(vec![Reply::stream_with(
        received,
        &[("request-id", "req_test_456")],
    )]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply was cut short",
            usage: None,
            model: None,
        }
    );
    assert_reply_facts(&sole_entry(&sink), received);
}

#[test]
fn the_final_counts_of_the_stream_are_the_usage_of_the_reply() {
    let events =
        message_start(100) + &text_block(0, "{\"answer\": true}") + &message_end("end_turn", 20);
    let stub = Stub::start(vec![Reply::stream(&events)]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let completion = gateway.call(&request()).expect("completes");
    assert_eq!(completion.response.usage, usage_of(100, 20));
    // 100 input at $0.10 per million and 20 output at $0.50 per million: 20 micro-dollars, as for a plain reply.
    assert_eq!(completion.cost.micro_dollars(), 20);
}

#[test]
fn a_streamed_truncated_or_refused_reply_keeps_its_final_usage() {
    let text = text_block(0, "{\"answer\"");
    let truncated = Stub::start(vec![Reply::stream(
        &(message_start(50) + &text + &message_end("max_tokens", 256)),
    )]);
    let (cut, _, _) = gateway(&truncated.base_url);
    let (error, _, _) = expect_provider_error(cut.call(&request()));
    assert_eq!(
        error,
        ProviderError::Truncated {
            usage: Some(usage_of(50, 256)),
            model: Some("claude-haiku-5-5".to_owned()),
        }
    );
    let refused = Stub::start(vec![Reply::stream(
        &(message_start(50) + &message_end("refusal", 3)),
    )]);
    let (refusal, _, _) = gateway(&refused.base_url);
    let (error, _, _) = expect_provider_error(refusal.call(&request()));
    assert_eq!(
        error,
        ProviderError::Refused {
            usage: Some(usage_of(50, 3)),
            model: Some("claude-haiku-5-5".to_owned()),
        }
    );
}

#[test]
fn thinking_blocks_are_skipped_and_the_key_is_checked_in_them() {
    let thinking = event(
        "content_block_start",
        &json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
    ) + &event(
        "content_block_delta",
        &json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "let me think"}}),
    ) + &event(
        "content_block_delta",
        &json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig_1"}}),
    ) + &event(
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 0}),
    );
    let redacted = event(
        "content_block_start",
        &json!({"type": "content_block_start", "index": 1, "content_block": {"type": "redacted_thinking", "data": "opaque"}}),
    ) + &event(
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 1}),
    );
    let events = message_start(3)
        + &thinking
        + &redacted
        + &text_block(2, "{\"answer\": true}")
        + &message_end("end_turn", 9);
    let stub = Stub::start(vec![Reply::stream(&events)]);
    let (plain, _, _) = gateway(&stub.base_url);
    let completion = plain
        .call(&request())
        .expect("the thinking blocks are skipped");
    assert_eq!(completion.response.text, "{\"answer\": true}");
    assert_eq!(completion.response.json, Some(json!({"answer": true})));

    // The key split over two thinking deltas is refused, although no text block holds it.
    let split_key = FAKE_KEY;
    let in_thinking = message_start(3)
        + &event(
            "content_block_start",
            &json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        )
        + &event(
            "content_block_delta",
            &json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": &split_key[..12]}}),
        )
        + &event(
            "content_block_delta",
            &json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": &split_key[12..]}}),
        )
        + &event(
            "content_block_stop",
            &json!({"type": "content_block_stop", "index": 0}),
        )
        + &text_block(1, "hi")
        + &message_end("end_turn", 9);
    let stub = Stub::start(vec![Reply::stream(&in_thinking)]);
    let (split, _, sink) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(split.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply contains the configured key",
            usage: Some(usage_of(3, 9)),
            model: None,
        }
    );
    let log = serde_json::to_string(&sink.events()).expect("the log serializes");
    assert!(!log.contains(FAKE_KEY), "{log}");
}

#[test]
fn a_block_type_the_rules_refuse_is_refused_in_a_stream_and_its_usage_is_charged() {
    let tool = event(
        "content_block_start",
        &json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "read", "input": {}}}),
    ) + &event(
        "content_block_delta",
        &json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{}"}}),
    ) + &event(
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 0}),
    );
    let events = message_start(3) + &tool + &text_block(1, "hi") + &message_end("end_turn", 9);
    let stub = Stub::start(vec![Reply::stream(&events)]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the message has a content block that is not text",
            usage: Some(usage_of(3, 9)),
            model: Some("claude-haiku-5-5".to_owned()),
        }
    );
    assert_eq!(attempts, 1);
}

#[test]
fn a_duplicate_key_in_a_stream_event_is_malformed_and_its_usage_is_not_read() {
    let in_start = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"a\",\"id\":\"b\"}}\n\n";
    let in_delta = format!(
        "{}event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"index\":0}}\n\n",
        message_start(3)
    );
    for events in [in_start.to_owned(), in_delta] {
        let stub = Stub::start(vec![Reply::stream(&events)]);
        let (gateway, _, _) = gateway(&stub.base_url);
        let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
        assert_eq!(
            error,
            ProviderError::Malformed {
                reason: "the reply repeats an object key",
                usage: None,
                model: None,
            }
        );
        assert_eq!(attempts, 1);
    }
}

#[test]
fn the_key_raw_escaped_or_split_over_two_deltas_refuses_the_streamed_reply() {
    let escaped_key = format!("\\u0073{}", &FAKE_KEY[1..]);
    let raw = text_block(0, FAKE_KEY);
    let escaped =
        text_block(0, "x").replace("\"text\":\"x\"", &format!("\"text\":\"{escaped_key}\""));
    let split = event(
        "content_block_start",
        &json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
    ) + &event(
        "content_block_delta",
        &json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": &FAKE_KEY[..12]}}),
    ) + &event(
        "content_block_delta",
        &json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": &FAKE_KEY[12..]}}),
    ) + &event(
        "content_block_stop",
        &json!({"type": "content_block_stop", "index": 0}),
    );
    for text in [raw, escaped, split] {
        let events = message_start(3) + &text + &message_end("end_turn", 5);
        let stub = Stub::start(vec![Reply::stream(&events)]);
        let (gateway, _, sink) = gateway(&stub.base_url);
        let result = gateway.call(&request());
        let rendered = format!("{result:?}");
        let (error, _, _) = expect_provider_error(result);
        assert_eq!(
            error,
            ProviderError::Malformed {
                reason: "the reply contains the configured key",
                usage: Some(usage_of(3, 5)),
                model: None,
            }
        );
        assert!(!rendered.contains(FAKE_KEY), "{rendered}");
        assert!(!format!("{error} {error:?}").contains(FAKE_KEY));
        let log = serde_json::to_string(&sink.events()).expect("the log serializes");
        assert!(!log.contains(FAKE_KEY), "{log}");
        assert_eq!(stub.received()[0].header("x-api-key"), Some(FAKE_KEY));
    }
}

#[test]
fn a_json_200_is_malformed_as_not_an_event_stream_and_charged_the_worst_case() {
    let stub = Stub::start(vec![Reply::json(
        200,
        &haiku_body("{\"answer\": true}", 5, 5),
    )]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply is not an event stream",
            usage: None,
            model: None,
        }
    );
    assert_eq!(attempts, 1);
    assert_eq!(sink.entries()[0].cost, reserved(&sink));
}

#[test]
fn invalid_utf8_in_a_stream_is_malformed() {
    let mut bytes = stream_of(&haiku_body("{\"answer\": true}", 5, 5)).into_bytes();
    bytes.insert(20, 0xff);
    let head = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    let stub = Stub::start(vec![Reply::raw(
        &[head.as_slice(), bytes.as_slice()].concat(),
    )]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply is not valid UTF-8",
            usage: None,
            model: None,
        }
    );
    assert_eq!(attempts, 1);
}

#[test]
fn a_stream_over_the_read_limit_is_malformed_and_logs_the_bytes_up_to_the_limit() {
    const LIMIT: usize = 8 * 1024 * 1024;
    let ping = event("ping", &json!({"type": "ping"}));
    let events = ping.repeat(LIMIT / ping.len() + 2);
    assert!(events.len() > LIMIT);
    let stub = Stub::start(vec![Reply::stream_with(
        &events,
        &[("request-id", "req_test_456")],
    )]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply is larger than the limit",
            usage: None,
            model: None,
        }
    );
    let entry = sole_entry(&sink);
    assert_eq!(
        entry.response_digest,
        Some(Digest::of_bytes(&events.as_bytes()[..LIMIT]))
    );
    assert_eq!(
        entry.response_bytes,
        Some(u64::try_from(LIMIT).expect("fits"))
    );
}

#[test]
fn a_stream_whose_first_event_comes_at_once_and_whose_last_comes_seconds_later_completes() {
    let first = message_start(4) + &text_block(0, "{\"answer\": true}");
    let last = message_end("end_turn", 2);
    let stub = Stub::start(vec![Reply::paced(&first, Duration::from_secs(3), &last)]);
    let (gateway, _, _) = gateway(&stub.base_url);
    let completion = gateway
        .call(&request())
        .expect("a stream that pauses is not a timeout");
    assert_eq!(completion.response.text, "{\"answer\": true}");
}

/// A 200 whose event stream `body` comes as one chunk of a chunked body. The server then waits `stall` and closes, or
/// closes at once when there is none. Without the final chunk the body is cut short.
fn chunked_base_url(body: &str, stall: Option<Duration>) -> String {
    chunked_base_url_as("text/event-stream", body, stall)
}

fn chunked_base_url_as(content_type: &str, body: &str, stall: Option<Duration>) -> String {
    chunked_bytes_base_url(content_type, body.as_bytes(), stall)
}

/// The same as `chunked_base_url_as`, for a body that need not be text.
fn chunked_bytes_base_url(content_type: &str, body: &[u8], stall: Option<Duration>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    let mut wire = format!(
        "HTTP/1.1 200 OK\r\nrequest-id: req_test_456\r\ncontent-type: {content_type}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
        body.len()
    )
    .into_bytes();
    wire.extend_from_slice(body);
    wire.extend_from_slice(b"\r\n");
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(&wire);
            let _ = stream.flush();
            if let Some(pause) = stall {
                thread::sleep(pause);
            }
        }
    });
    format!("http://{address}")
}

fn complete_answer() -> String {
    message_start(7) + &text_block(0, "{\"answer\": true}") + &message_end("end_turn", 2)
}

#[test]
fn a_stream_that_is_cut_after_message_stop_is_judged_complete() {
    let base_url = chunked_base_url(&complete_answer(), None);
    let (gateway, _, _) = gateway(&base_url);
    let completion = gateway
        .call(&request())
        .expect("the complete stream is judged");
    assert_eq!(completion.response.text, "{\"answer\": true}");
    assert_eq!(completion.response.usage, usage_of(7, 2));
}

#[test]
fn a_stream_that_stalls_after_message_stop_is_judged_complete() {
    let base_url = chunked_base_url(&complete_answer(), Some(Duration::from_secs(2)));
    let (gateway, _, _) = gateway_with_timeout(&base_url, Duration::from_millis(300));
    let completion = gateway
        .call(&request())
        .expect("the complete stream is judged before the time limit is reported");
    assert_eq!(completion.response.usage, usage_of(7, 2));
}

#[test]
fn a_stream_that_stalls_before_message_stop_still_times_out() {
    let body = message_start(7) + &text_block(0, "{\"answer\": true}");
    let base_url = chunked_base_url(&body, Some(Duration::from_secs(2)));
    let (gateway, _, _) = gateway_with_timeout(&base_url, Duration::from_millis(300));
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(error, ProviderError::Timeout);
}

#[test]
fn a_stream_cut_in_chunks_before_message_stop_is_cut_short() {
    let body = message_start(7) + &text_block(0, "{\"answer\": true}");
    let base_url = chunked_base_url(&body, None);
    let (gateway, _, _) = gateway(&base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply was cut short",
            usage: None,
            model: None,
        }
    );
}

#[test]
fn a_complete_stream_over_the_read_limit_is_still_refused() {
    const LIMIT: usize = 8 * 1024 * 1024;
    let ping = event("ping", &json!({"type": "ping"}));
    let events = complete_answer() + &ping.repeat(LIMIT / ping.len() + 2);
    assert!(events.len() > LIMIT);
    let stub = Stub::start(vec![Reply::stream_with(
        &events,
        &[("request-id", "req_test_456")],
    )]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply is larger than the limit",
            usage: None,
            model: None,
        }
    );
    assert_eq!(
        sole_entry(&sink).response_digest,
        Some(Digest::of_bytes(&events.as_bytes()[..LIMIT]))
    );
}

#[test]
fn a_stream_without_an_output_count_is_malformed_and_charged_the_worst_case() {
    let events = message_start(100)
        + &text_block(0, "{\"answer\": true}")
        + &event(
            "message_delta",
            &json!({"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                    "usage": {"input_tokens": 100}}),
        )
        + &event("message_stop", &json!({"type": "message_stop"}));
    let stub = Stub::start(vec![Reply::stream(&events)]);
    let (gateway, _, sink) = gateway(&stub.base_url);
    let (error, attempts, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the stream gives no output count",
            usage: None,
            model: None,
        }
    );
    assert_eq!(attempts, 1);
    assert_eq!(sink.entries()[0].cost, reserved(&sink));
}

fn error_event() -> String {
    event(
        "error",
        &json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}),
    )
}

#[test]
fn an_error_event_before_a_dropped_read_is_reported_as_the_error() {
    let base_url = chunked_base_url(&(message_start(3) + &error_event()), None);
    let (gateway, _, _) = gateway(&base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the stream reported an error",
            usage: None,
            model: None,
        }
    );
}

#[test]
fn an_error_event_before_a_stalled_read_is_reported_as_the_error_not_a_timeout() {
    let base_url = chunked_base_url(
        &(message_start(3) + &error_event()),
        Some(Duration::from_secs(2)),
    );
    let (gateway, _, _) = gateway_with_timeout(&base_url, Duration::from_millis(300));
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the stream reported an error",
            usage: None,
            model: None,
        }
    );
}

#[test]
fn a_key_in_a_stream_cut_before_its_stop_is_refused_with_the_key_phrase() {
    let base_url = chunked_base_url(&(message_start(3) + &text_block(0, FAKE_KEY)), None);
    let (gateway, _, _) = gateway(&base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply contains the configured key",
            usage: None,
            model: None,
        }
    );
}

#[test]
fn a_complete_stream_with_the_key_cut_after_its_stop_is_charged_its_usage() {
    let body = message_start(3) + &text_block(0, FAKE_KEY) + &message_end("end_turn", 5);
    let base_url = chunked_base_url(&body, None);
    let (gateway, _, _) = gateway(&base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply contains the configured key",
            usage: Some(usage_of(3, 5)),
            model: None,
        }
    );
}

#[test]
fn a_json_200_cut_short_keeps_the_read_error_and_is_charged_the_worst_case() {
    let base_url = chunked_base_url_as("application/json", "{\"id\":", None);
    let (gateway, _, _) = gateway(&base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply was cut short",
            usage: None,
            model: None,
        }
    );
}

#[test]
fn a_read_that_stops_inside_a_character_is_cut_short_not_an_invalid_stream() {
    let whole = (message_start(3) + &text_block(0, "é")).into_bytes();
    let at = whole
        .windows(2)
        .position(|pair| pair == [0xC3, 0xA9])
        .expect("the character");
    let base_url = chunked_bytes_base_url("text/event-stream", &whole[..at + 1], None);
    let (gateway, _, _) = gateway(&base_url);
    let (error, _, _) = expect_provider_error(gateway.call(&request()));
    assert_eq!(
        error,
        ProviderError::Malformed {
            reason: "the reply was cut short",
            usage: None,
            model: None,
        }
    );
}
