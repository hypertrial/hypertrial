//! The key in use, and what a reply may say about it: a key in an answer, written as a JSON escape, split over two text parts,
//! in an event after the final one, or in a stream with no final event; a key in a complete reply, which is charged its
//! usage; and the redaction of key-shaped text at 15 and 16 characters after `sk-`. Every key here is fake.

mod openai_support;
mod support;

use hypertrial_model::{CallError, ProviderError};
use openai_support::*;
use serde_json::json;
use support::{Reply, Stub};

/// A `response.completed` stream whose response has `output`, written as text, with 100 input and 20 output tokens.
fn stream_with_raw_output(output: &str) -> String {
    let response = format!(
        r#"{{"id":"resp_01","model":"{MODEL}","status":"completed","service_tier":"default","output":{output},"usage":{{"input_tokens":100,"output_tokens":20}}}}"#
    );
    raw_completed_stream(&response)
}

/// A message item holding one `output_text` part whose text is `text`, written as it is.
fn raw_message(text: &str) -> String {
    format!(
        r#"[{{"type":"message","id":"msg_01","role":"assistant","status":"completed","content":[{{"type":"output_text","text":"{text}","annotations":[]}}]}}]"#
    )
}

/// The reply `body` must be refused for the key, as malformed. Its usage is charged when `usage_charged`, and the worst
/// case otherwise. The key does not appear in the error, nor in the log.
fn refused_for_key(body: &str, usage_charged: bool) {
    let stub = Stub::start(vec![reply(body)]);
    let h = default_gateway(&stub.base_url);
    let (error, _) = provider_error(h.gateway.call(&request()));
    match &error {
        ProviderError::Malformed { reason, usage, .. } => {
            assert_eq!(*reason, KEY_REASON, "{error:?}");
            assert_eq!(usage.is_some(), usage_charged, "{error:?}");
        }
        other => panic!("expected the key to refuse the reply, got {other:?}"),
    }
    let expected_cost = if usage_charged {
        // 100 input at $1.00 and 20 output at $5.00 is 200 micro-dollars.
        200
    } else {
        request_reservation()
    };
    assert_eq!(last_cost(&h.sink), expected_cost);
    assert!(
        !format!("{error:?} {error}").contains(FAKE_KEY),
        "the error shows no key"
    );
    let log = serde_json::to_string(&h.sink.entries()).expect("the log serializes");
    assert!(!log.contains(FAKE_KEY), "the log shows no key");
}

#[test]
fn a_key_written_as_a_json_escape_in_the_answer_is_refused_and_charged_its_usage() {
    // The raw bytes hold the key only in escaped form, so only the decoded text shows it.
    let body = stream_with_raw_output(&raw_message(ESCAPED_KEY));
    assert!(
        !body.contains(FAKE_KEY),
        "the raw bytes do not hold the key"
    );
    refused_for_key(&body, true);
}

#[test]
fn a_key_split_over_two_text_parts_is_refused_and_charged_its_usage() {
    let output = json!([message(&[
        text("sk-FAKE-OPENAI-"),
        text("TEST-KEY-0123456789")
    ])])
    .to_string();
    let body = stream_with_raw_output(&output);
    assert!(!body.contains(FAKE_KEY), "no single part holds the key");
    refused_for_key(&body, true);
}

#[test]
fn a_key_in_an_event_after_the_final_one_is_refused_and_charged_its_usage() {
    let delta = |text: &str| {
        raw_event(
            Some("response.output_text.delta"),
            &format!(r#"{{"type":"response.output_text.delta","delta":"{text}"}}"#),
        )
    };
    let final_then = |after: String| {
        opening() + &final_event("response.completed", &response("completed")) + &after + DONE
    };
    let escaped = final_then(delta(ESCAPED_KEY));
    assert!(
        !escaped.contains(FAKE_KEY),
        "the raw bytes do not hold the key"
    );
    refused_for_key(&escaped, true);
    refused_for_key(&final_then(delta(FAKE_KEY)), true);
}

#[test]
fn a_key_in_a_stream_with_no_final_event_is_refused_with_the_worst_case_charged() {
    let created = raw_event(
        Some("response.created"),
        r#"{"type":"response.created","response":{}}"#,
    );
    let delta = |text: &str| {
        raw_event(
            Some("response.output_text.delta"),
            &format!(r#"{{"type":"response.output_text.delta","delta":"{text}"}}"#),
        )
    };
    let escaped = created.clone() + &delta(ESCAPED_KEY);
    assert!(
        !escaped.contains(FAKE_KEY),
        "the raw bytes do not hold the key"
    );
    refused_for_key(&escaped, false);
    refused_for_key(&(created + &delta(FAKE_KEY)), false);
}

#[test]
fn a_complete_reply_that_holds_the_key_is_charged_its_reported_usage() {
    // The key in the answer's text.
    let answer = format!(r#"{{"answer": true, "note": "{FAKE_KEY}"}}"#);
    let output = json!([message(&[text(&answer)])]);
    refused_for_key(&completed_stream(json!({"output": output})), true);

    // The key as the response's id.
    refused_for_key(&completed_stream(json!({"id": FAKE_KEY})), true);
}

/// Sends a reply whose error message is `message`, and returns the message the provider keeps.
fn kept_error_message(message: &str) -> String {
    let body = json!({ "error": { "message": message } }).to_string();
    let stub = Stub::start(vec![Reply::json(400, &body)]);
    let h = default_gateway(&stub.base_url);
    match h.gateway.call(&request()) {
        Err(CallError::Provider {
            error: ProviderError::InvalidRequest { message, .. },
            ..
        }) => message,
        other => panic!("expected the request to be rejected, got {other:?}"),
    }
}

#[test]
fn a_key_shaped_run_of_15_characters_after_sk_dash_is_kept_and_16_is_redacted() {
    // Letters, digits, dashes and underscores all belong to the run.
    let run15 = "a-b_c-d_e-f_g-h";
    let run16 = "a-b_c-d_e-f_g-hi";
    assert_eq!(run15.len(), 15);
    assert_eq!(run16.len(), 16);

    assert_eq!(
        kept_error_message(&format!("bad sk-{run15}")),
        format!("bad sk-{run15}")
    );
    assert_eq!(
        kept_error_message(&format!("bad sk-{run16}")),
        "bad [redacted]"
    );
    // An `sk-` that follows a letter is part of a word, so it is kept whatever its run.
    assert_eq!(
        kept_error_message(&format!("bad xsk-{run16}")),
        format!("bad xsk-{run16}")
    );
    // The Anthropic prefix is redacted at any length.
    assert_eq!(kept_error_message("bad sk-ant-x"), "bad [redacted]");
    // Text with no key shape is kept.
    assert_eq!(
        kept_error_message("bad request: field missing"),
        "bad request: field missing"
    );
}

#[test]
fn a_key_shaped_run_of_15_or_16_characters_is_the_same_rule_for_a_request_id() {
    let run15 = "a-b_c-d_e-f_g-h";
    let run16 = "a-b_c-d_e-f_g-hi";
    for (id, expected) in [
        (format!("sk-{run15}"), format!("sk-{run15}")),
        (format!("sk-{run16}"), "invalid".to_owned()),
        (format!("xsk-{run16}"), format!("xsk-{run16}")),
    ] {
        let stub = Stub::start(vec![Reply::stream_with(
            &completed_stream(json!({})),
            &[("x-request-id", id.as_str())],
        )]);
        let h = default_gateway(&stub.base_url);
        let completion = h.gateway.call(&request()).expect("completes");
        assert_eq!(
            completion
                .response
                .provider_request_id
                .as_ref()
                .map(|id| id.as_str()),
            Some(expected.as_str()),
            "the request id {id}"
        );
    }
}
