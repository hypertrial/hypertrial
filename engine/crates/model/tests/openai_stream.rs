//! The event stream of the OpenAI provider, and what a reply is judged on: the read that times out, the size limit, the
//! order and shape of the events, the shape of the answer, and what each attempt leaves in the diagnostics. Every reply is
//! scripted on a loopback stub, and every key is fake.

mod openai_support;
mod support;

use hypertrial_model::{CallError, Completion, Diagnostics, ProviderError};
use openai_support::*;
use serde_json::{Value, json};
use std::time::Duration;
use support::{Reply, Stub, event, secs};

/// A complete stream, with a comment line after its end marker, so that the whole body is `total` bytes. The comment is one
/// line, and no event is made of it.
fn padded_to(total: usize) -> String {
    let mut body = completed_stream(json!({}));
    let padding = total
        .checked_sub(body.len() + 2)
        .expect("the stream is shorter than the total");
    body += &format!(":{}\n", "x".repeat(padding));
    assert_eq!(body.len(), total, "the body is the total");
    body
}

/// Sends a reply whose answer is `output`, on a request with no schema, and returns the result and the charge.
fn answer_with(output: Value) -> (Result<Completion, CallError>, u64) {
    let body = completed_stream_with_output(output);
    let stub = Stub::start(vec![reply(&body)]);
    let h = default_gateway(&stub.base_url);
    let result = h.gateway.call(&request_without_schema());
    let cost = last_cost(&h.sink);
    (result, cost)
}

fn completed_stream_with_output(output: Value) -> String {
    stream(
        "response.completed",
        &with(response("completed"), json!({ "output": output })),
    )
}

#[test]
fn a_read_that_times_out_before_the_final_event_is_a_timeout_and_one_that_has_it_stands() {
    // The stream stops after its opening events, and the rest comes two seconds later. A 300-millisecond limit ends the
    // read first.
    let rest = final_event("response.completed", &response("completed")) + DONE;
    let stub = Stub::start(vec![Reply::paced(&opening(), secs(2), &rest)]);
    let h = gateway(
        &stub.base_url,
        Duration::from_millis(300),
        10_000_000,
        one_attempt(),
    );
    let (error, attempts) = provider_error(h.gateway.call(&request()));
    assert!(matches!(error, ProviderError::Timeout), "{error:?}");
    assert_eq!(attempts, 1);
    assert_eq!(last_cost(&h.sink), request_reservation());

    // The final event arrives before the wait, so it stands even though the connection stays open to the limit.
    let stub = Stub::start(vec![Reply::paced(
        &completed_stream(json!({})),
        secs(2),
        "",
    )]);
    let h = gateway(
        &stub.base_url,
        Duration::from_millis(300),
        10_000_000,
        one_attempt(),
    );
    let completion = h.gateway.call(&request()).expect("the final event stands");
    assert_eq!(completion.response.text, ANSWER);
}

#[test]
fn a_reply_that_stalls_before_its_headers_is_a_timeout() {
    let stub = Stub::start(vec![
        Reply::stream_with(&completed_stream(json!({})), &[]).delayed(secs(2)),
    ]);
    let h = gateway(
        &stub.base_url,
        Duration::from_millis(300),
        10_000_000,
        one_attempt(),
    );
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(matches!(error, ProviderError::Timeout), "{error:?}");
}

#[test]
fn a_body_over_32_mebibytes_is_refused_even_after_its_final_event() {
    let stub = Stub::start(vec![reply(&padded_to(32 * MIB + 1))]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(
        matches!(
            error,
            ProviderError::Malformed {
                reason: "the reply is larger than the limit",
                usage: None,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(last_cost(&h.sink), request_reservation());
}

#[test]
fn a_body_between_8_and_32_mebibytes_is_read_and_one_of_exactly_32_is_accepted() {
    for total in [8 * MIB + 1, 32 * MIB] {
        let stub = Stub::start(vec![reply(&padded_to(total))]);
        let h = default_gateway(&stub.base_url);
        let completion = h
            .gateway
            .call(&request())
            .unwrap_or_else(|error| panic!("a body of {total} bytes gave {error:?}"));
        assert_eq!(completion.response.text, ANSWER, "a body of {total} bytes");
    }
}

#[test]
fn an_event_name_that_disagrees_with_its_type_is_malformed_and_the_type_alone_is_read() {
    let data = json!({"type": "response.failed", "response": response("completed")}).to_string();
    let disagreeing = opening() + &raw_event(Some("response.completed"), &data) + DONE;
    let stub = Stub::start(vec![reply(&disagreeing)]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    assert_eq!(last_cost(&h.sink), request_reservation());

    // An opening event whose name and type disagree is malformed too.
    let mistyped_delta = raw_event(
        Some("response.created"),
        r#"{"type":"response.output_text.delta","delta":"x"}"#,
    ) + &final_event("response.completed", &response("completed"))
        + DONE;
    let stub = Stub::start(vec![reply(&mistyped_delta)]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );

    // Control: with no name, the type is what counts, and the stream is accepted.
    let type_only =
        opening() + &raw_event(None, &data.replace("response.failed", "response.completed")) + DONE;
    let stub = Stub::start(vec![reply(&type_only)]);
    let completion = default_gateway(&stub.base_url)
        .gateway
        .call(&request())
        .expect("a type with no name is read");
    assert_eq!(completion.response.text, ANSWER);
}

#[test]
fn a_final_event_that_arrived_whole_stands_when_the_body_then_fails_to_read() {
    // The body declares 100 bytes more than it sends, so the read fails after the final event.
    let body = completed_stream(json!({}));
    let raw = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len() + 100
    );
    let stub = Stub::start(vec![Reply::raw(raw.as_bytes())]);
    let h = default_gateway(&stub.base_url);
    let completion = h.gateway.call(&request()).expect("the final event stands");
    assert_eq!(completion.response.text, ANSWER);
}

#[test]
fn a_second_end_marker_is_malformed_and_charged_the_final_usage() {
    let stub = Stub::start(vec![reply(&(completed_stream(json!({})) + DONE))]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: Some(_), .. }),
        "{error:?}"
    );
    // 100 input at $1.00 and 20 output at $5.00 is 200 micro-dollars.
    assert_eq!(last_cost(&h.sink), 200);

    // Control: one end marker after the final event is allowed.
    let stub = Stub::start(vec![completed(json!({}))]);
    default_gateway(&stub.base_url)
        .gateway
        .call(&request())
        .expect("one end marker is allowed");
}

#[test]
fn an_error_event_is_malformed_before_the_final_event_and_after_it() {
    let error_data = json!({"type": "error", "message": "boom"});
    // Before the final event: the stream failed, so there is no usage to charge.
    let before = event("error", &error_data) + &completed_stream(json!({}));
    let stub = Stub::start(vec![reply(&before)]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    assert_eq!(last_cost(&h.sink), request_reservation());

    // After the final event: it is an event after the final one, so the final usage is charged.
    let after = opening()
        + &final_event("response.completed", &response("completed"))
        + &event("error", &error_data)
        + DONE;
    let stub = Stub::start(vec![reply(&after)]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: Some(_), .. }),
        "{error:?}"
    );
    assert_eq!(last_cost(&h.sink), 200);
}

#[test]
fn a_final_event_with_no_response_or_a_null_one_is_malformed_with_no_usage() {
    for data in [
        json!({"type": "response.completed"}),
        json!({"type": "response.completed", "response": null}),
    ] {
        let events = opening() + &event("response.completed", &data) + DONE;
        let stub = Stub::start(vec![reply(&events)]);
        let h = default_gateway(&stub.base_url);
        let (error, _) = provider_error(h.gateway.call(&request()));
        assert!(
            matches!(
                error,
                ProviderError::Malformed {
                    reason: "a stream event lacks a field it needs",
                    usage: None,
                    ..
                }
            ),
            "{data} gave {error:?}"
        );
        assert_eq!(last_cost(&h.sink), request_reservation(), "{data}");
    }
}

#[test]
fn a_repeated_key_is_malformed_in_any_event_even_one_the_client_ignores() {
    // In a delta, which the client parses and then ignores.
    let delta = raw_event(
        Some("response.output_text.delta"),
        r#"{"type":"response.output_text.delta","delta":"a","delta":"b"}"#,
    );
    let events = delta + &final_event("response.completed", &response("completed")) + DONE;
    let stub = Stub::start(vec![reply(&events)]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    assert_eq!(last_cost(&h.sink), request_reservation());

    // In the usage of the final response.
    let stub = Stub::start(vec![raw_completed(
        r#"{"input_tokens":100,"input_tokens":100,"output_tokens":20}"#,
    )]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(
        matches!(error, ProviderError::Malformed { usage: None, .. }),
        "{error:?}"
    );
    assert_eq!(last_cost(&h.sink), request_reservation());
}

#[test]
fn an_event_type_this_client_does_not_know_is_parsed_and_ignored() {
    let unknown = raw_event(
        Some("response.some_new_event"),
        r#"{"type":"response.some_new_event","detail":{"n":1}}"#,
    );
    let events =
        opening() + &unknown + &final_event("response.completed", &response("completed")) + DONE;
    let stub = Stub::start(vec![reply(&events)]);
    let completion = default_gateway(&stub.base_url)
        .gateway
        .call(&request())
        .expect("an unknown event is ignored");
    assert_eq!(completion.response.text, ANSWER);
}

#[test]
fn an_answer_of_two_messages_an_unknown_item_an_unknown_part_or_no_text_is_malformed_and_charged_its_usage()
 {
    let cases = [
        (
            "two messages",
            json!([message(&[text("a")]), message(&[text("b")])]),
        ),
        (
            "an unknown item",
            json!([
                {"type": "web_search_call", "id": "ws_1", "status": "completed"},
                message(&[text("a")])
            ]),
        ),
        (
            "an unknown part",
            json!([message(&[
                json!({"type": "summary_text", "text": "a"}),
                text("b")
            ])]),
        ),
        ("an empty text", json!([message(&[text("")])])),
        ("a message with no parts", json!([message(&[])])),
        (
            "no message",
            json!([{"type": "reasoning", "id": "rs_1", "summary": []}]),
        ),
        (
            "a message with no content",
            json!([{"type": "message", "id": "msg_1", "role": "assistant", "status": "completed"}]),
        ),
    ];
    for (what, output) in cases {
        let (result, cost) = answer_with(output);
        assert!(
            matches!(
                result,
                Err(CallError::Provider {
                    error: ProviderError::Malformed { usage: Some(_), .. },
                    ..
                })
            ),
            "{what} gave {result:?}"
        );
        // 100 input at $1.00 and 20 output at $5.00 is 200 micro-dollars.
        assert_eq!(cost, 200, "{what} is charged its usage");
    }
}

#[test]
fn an_answer_is_its_text_parts_joined_in_order_after_the_reasoning_items_are_skipped() {
    let output = json!([
        {"type": "reasoning", "id": "rs_1", "summary": []},
        message(&[text("{\"answer\""), text(": true}")])
    ]);
    let (result, _) = answer_with(output);
    assert_eq!(result.expect("completes").response.text, ANSWER);
}

#[test]
fn the_diagnostics_of_one_attempt_do_not_survive_into_the_next() {
    let stub = Stub::start(vec![
        completed(json!({})),
        Reply::json(400, r#"{"error":{"message":"bad request"}}"#),
        Reply::raw(b""),
    ]);
    let h = default_gateway(&stub.base_url);

    h.gateway
        .call(&request_named("call-1"))
        .expect("the first call completes");
    let first = h.diagnostics.last();
    assert_eq!(first.model(), Some(MODEL));
    assert_eq!(first.service_tier(), Some("default"));
    assert_eq!(first.status(), Some("completed"));
    assert_eq!(first.reasoning_tokens(), Some(12));
    assert_eq!(first.content_type(), Some("text/event-stream"));

    let (error, _) = provider_error(h.gateway.call(&request_named("call-2")));
    assert!(
        matches!(
            error,
            ProviderError::InvalidRequest {
                status: Some(400),
                ..
            }
        ),
        "{error:?}"
    );
    let second = h.diagnostics.last();
    assert_eq!(second.model(), None, "the first reply's model is gone");
    assert_eq!(second.service_tier(), None);
    assert_eq!(second.status(), None);
    assert_eq!(second.reasoning_tokens(), None);
    assert_eq!(second.content_type(), Some("application/json"));

    let (error, _) = provider_error(h.gateway.call(&request_named("call-3")));
    assert!(
        matches!(error, ProviderError::Transport { .. }),
        "{error:?}"
    );
    assert_eq!(
        h.diagnostics.last(),
        Diagnostics::default(),
        "a failure before any reply leaves nothing"
    );
}

#[test]
fn after_a_retry_the_diagnostics_describe_the_attempt_that_answered() {
    let stub = Stub::start(vec![
        Reply::status_with(503, "{}", &[]),
        completed(json!({})),
    ]);
    let h = default_gateway(&stub.base_url);
    let completion = h.gateway.call(&request()).expect("the retry answers");
    assert_eq!(completion.attempts, 2);
    let last = h.diagnostics.last();
    assert_eq!(last.model(), Some(MODEL));
    assert_eq!(last.content_type(), Some("text/event-stream"));
}

#[test]
fn a_content_type_with_parameters_is_an_event_stream_and_its_diagnostics_keep_the_media_type_alone()
{
    let body = completed_stream(json!({}));
    let with_charset = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n{body}"
    );
    let stub = Stub::start(vec![Reply::raw(with_charset.as_bytes())]);
    let h = default_gateway(&stub.base_url);
    h.gateway
        .call(&request())
        .expect("a charset does not change the media type");
    assert_eq!(
        h.diagnostics.last().content_type(),
        Some("text/event-stream")
    );

    // A media type is compared without regard to case.
    let upper = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: TEXT/EVENT-STREAM;charset=UTF-8\r\nConnection: close\r\n\r\n{body}"
    );
    let stub = Stub::start(vec![Reply::raw(upper.as_bytes())]);
    default_gateway(&stub.base_url)
        .gateway
        .call(&request())
        .expect("the media type is read without regard to case");
}

#[test]
fn a_media_type_may_hold_a_slash_and_a_plus_but_nothing_else_odd_in_the_diagnostics() {
    let reply_with_type = |media: &str| {
        format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: {media}; charset=utf-8\r\nConnection: close\r\n\r\n{{\"error\":{{\"message\":\"bad\"}}}}"
        )
    };

    let stub = Stub::start(vec![Reply::raw(
        reply_with_type("application/problem+json").as_bytes(),
    )]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    assert!(
        matches!(
            error,
            ProviderError::InvalidRequest {
                status: Some(400),
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(
        h.diagnostics.last().content_type(),
        Some("application/problem+json")
    );

    let stub = Stub::start(vec![Reply::raw(reply_with_type("bad type/x").as_bytes())]);
    let h = default_gateway(&stub.base_url);
    let _ = provider_error(h.gateway.call(&request()));
    assert_eq!(h.diagnostics.last().content_type(), Some("invalid"));
}
