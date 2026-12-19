//! Turns a Messages API reply into a [`Response`] or a [`ProviderError`]. These are pure functions over bytes, so they
//! can be tested without a network. No input may panic: a reply that cannot be read is an error.

use crate::provider::ProviderError;
use crate::response::{Response, StopReason, Usage};
use hypertrial_contracts::Digest;
use serde_json::{Map, Value};
use std::time::Duration;

const MESSAGE: &str = "message";
const SECRET_PREFIX: &str = "sk-ant-";
const TEXT_LIMIT: usize = 500;

/// Parses a 200 reply. `requested_model` is the model the request named, and `structured` says whether the request
/// asked for JSON, which the answer must then parse as.
pub(super) fn success(
    body: &[u8],
    requested_model: &str,
    structured: bool,
    provider_request_id: Option<String>,
) -> Result<Response, ProviderError> {
    let root: Value =
        serde_json::from_slice(body).map_err(|_| malformed("the reply is not JSON", None))?;
    let object = root
        .as_object()
        .ok_or_else(|| malformed("the reply is not a JSON object", None))?;
    let usage_read = usage(object.get("usage"));
    let reported = usage_read.as_ref().ok().copied();
    let fail = |reason: &'static str| malformed(reason, reported);

    if object.get("type").and_then(Value::as_str) != Some(MESSAGE) {
        return Err(fail("the reply is not a message"));
    }
    let message_id = text_field(object, "id").ok_or_else(|| fail("the message has no id"))?;
    let model = text_field(object, "model").ok_or_else(|| fail("the message names no model"))?;
    // A reply from another model is priced by a different table, so its usage cannot be trusted for this request.
    if model != requested_model {
        return Err(malformed("the reply names a different model", None));
    }
    match object.get("stop_reason").and_then(Value::as_str) {
        Some("end_turn") => {}
        Some("refusal") => return Err(ProviderError::Refused { usage: reported }),
        Some("max_tokens") => return Err(ProviderError::Truncated { usage: reported }),
        _ => return Err(fail("the reply stopped for an unexpected reason")),
    }
    let usage = usage_read.map_err(|reason| malformed(reason, None))?;

    let blocks = object
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("the message has no content"))?;
    let mut text = String::new();
    for block in blocks {
        match (
            block.get("type").and_then(Value::as_str),
            block.get("text").and_then(Value::as_str),
        ) {
            (Some("text"), Some(piece)) => text.push_str(piece),
            _ => return Err(fail("the message has a content block that is not text")),
        }
    }
    if text.is_empty() {
        return Err(fail("the message has no text"));
    }
    let json = if structured {
        let parsed: Value =
            serde_json::from_str(&text).map_err(|_| fail("the structured answer is not JSON"))?;
        Some(parsed)
    } else {
        None
    };

    Ok(Response {
        text,
        json,
        stop_reason: StopReason::EndTurn,
        usage,
        provider_request_id,
        message_id,
        model: model.to_owned(),
        response_digest: Digest::of_bytes(body),
    })
}

/// Maps a non-200 reply to an error. The provider's message is scrubbed of the key and shortened.
pub(super) fn failure(
    status: u16,
    body: &[u8],
    retry_after: Option<Duration>,
    key: &str,
) -> ProviderError {
    let message = error_message(body, key);
    match status {
        400 | 404 | 413 | 422 => ProviderError::InvalidRequest {
            status: Some(status),
            message,
        },
        401 | 403 => ProviderError::Auth { status, message },
        429 => ProviderError::RateLimited {
            retry_after,
            message,
        },
        503 | 529 => ProviderError::Overloaded { message },
        _ => ProviderError::Api { status, message },
    }
}

fn malformed(reason: &'static str, usage: Option<Usage>) -> ProviderError {
    ProviderError::Malformed { reason, usage }
}

fn text_field(object: &Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn usage(value: Option<&Value>) -> Result<Usage, &'static str> {
    const COUNT: &str = "the usage has a missing or malformed count";
    let object = value
        .and_then(Value::as_object)
        .ok_or("the reply has no usage")?;
    let required = |key: &str| object.get(key).and_then(Value::as_u64).ok_or(COUNT);
    // Cache counts may be absent or null: the reply then reports none.
    let optional = |key: &str| match object.get(key) {
        None | Some(Value::Null) => Ok(0),
        Some(value) => value.as_u64().ok_or(COUNT),
    };
    Ok(Usage {
        input_tokens: required("input_tokens")?,
        output_tokens: required("output_tokens")?,
        cache_write_tokens: optional("cache_creation_input_tokens")?,
        cache_read_tokens: optional("cache_read_input_tokens")?,
    })
}

fn error_message(body: &[u8], key: &str) -> String {
    let raw = serde_json::from_slice::<Value>(body)
        .ok()
        .as_ref()
        .and_then(|value| value.pointer("/error/message"))
        .and_then(Value::as_str)
        .map_or_else(|| String::from_utf8_lossy(body).into_owned(), str::to_owned);
    scrub(&raw, key)
}

/// Removes the key and anything shaped like one, then shortens the text.
pub(super) fn scrub(text: &str, key: &str) -> String {
    let without_key = if key.is_empty() {
        text.to_owned()
    } else {
        text.replace(key, "[redacted]")
    };
    let mut scrubbed = String::with_capacity(without_key.len());
    let mut rest = without_key.as_str();
    while let Some(at) = rest.find(SECRET_PREFIX) {
        scrubbed.push_str(&rest[..at]);
        scrubbed.push_str("[redacted]");
        let after = &rest[at + SECRET_PREFIX.len()..];
        let run = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
            .count();
        rest = &after[run..];
    }
    scrubbed.push_str(rest);
    if scrubbed.chars().count() <= TEXT_LIMIT {
        scrubbed
    } else {
        let mut short: String = scrubbed.chars().take(TEXT_LIMIT).collect();
        short.push_str("...");
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const MODEL: &str = "claude-haiku-5-5";

    /// JSON built from the keys and values a reply can contain, so the parser meets realistic shapes and near misses.
    fn json_value() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(Value::from),
            any::<f64>().prop_map(Value::from),
            "[ -~]{0,12}".prop_map(Value::String),
            prop::sample::select(vec![
                "message",
                "text",
                "end_turn",
                "refusal",
                "max_tokens",
                "tool_use",
                MODEL
            ])
            .prop_map(|s| Value::String(s.to_owned())),
        ];
        leaf.prop_recursive(4, 48, 6, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
                prop::collection::btree_map(
                    prop::sample::select(vec![
                        "type",
                        "id",
                        "model",
                        "content",
                        "stop_reason",
                        "usage",
                        "text",
                        "input_tokens",
                        "output_tokens",
                        "cache_creation_input_tokens",
                        "cache_read_input_tokens",
                        "error",
                        "message",
                    ])
                    .prop_map(str::to_owned),
                    inner,
                    0..6,
                )
                .prop_map(|map| Value::Object(map.into_iter().collect())),
            ]
        })
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic_the_success_parser(
            bytes in prop::collection::vec(any::<u8>(), 0..512),
            structured in any::<bool>(),
        ) {
            let _ = success(&bytes, MODEL, structured, None);
        }

        #[test]
        fn arbitrary_json_never_panics_the_success_parser(
            value in json_value(),
            structured in any::<bool>(),
        ) {
            let bytes = serde_json::to_vec(&value).expect("JSON encodes");
            let _ = success(&bytes, MODEL, structured, None);
        }

        #[test]
        fn arbitrary_json_never_panics_the_failure_mapping(
            value in json_value(),
            status in 100_u16..600,
            key_text in "[ -~]{0,40}",
        ) {
            let bytes = serde_json::to_vec(&value).expect("JSON encodes");
            let _ = failure(status, &bytes, None, &key_text);
        }

        #[test]
        fn a_key_is_never_in_the_scrubbed_text(
            before in "[ -~]{0,30}",
            after in "[ -~]{0,30}",
            key_body in "[A-Za-z0-9_-]{20,40}",
        ) {
            let key = format!("sk-ant-{key_body}");
            let text = format!("{before} {key} {after} sk-ant-{key_body}");
            let scrubbed = scrub(&text, &key);
            prop_assert!(!scrubbed.contains(&key));
            prop_assert!(!scrubbed.contains(&key_body));
        }
    }

    #[test]
    fn a_plain_answer_parses() {
        let body = br#"{"id":"m1","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":1}}"#;
        let response = success(body, MODEL, false, Some("r".to_owned())).expect("parses");
        assert_eq!(response.text, "hi");
        assert_eq!(response.json, None);
        assert_eq!(response.usage.input_tokens, 3);
        assert_eq!(
            response.usage.cache_write_tokens, 0,
            "a missing cache count is zero"
        );
    }

    #[test]
    fn a_null_cache_count_is_zero() {
        let body = br#"{"id":"m1","type":"message","model":"claude-haiku-5-5","content":[{"type":"text","text":"{}"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":1,"cache_creation_input_tokens":null}}"#;
        assert!(success(body, MODEL, true, None).is_ok());
    }

    #[test]
    fn scrub_shortens_long_text_at_a_character_boundary() {
        let text = "é".repeat(600);
        let scrubbed = scrub(&text, "");
        assert_eq!(scrubbed.chars().count(), TEXT_LIMIT + 3);
    }

    #[test]
    fn an_empty_key_does_not_erase_the_text() {
        assert_eq!(scrub("hello", ""), "hello");
    }
}
