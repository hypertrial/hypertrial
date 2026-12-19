//! Turns a Messages API reply into a [`Response`] or a [`ProviderError`]. These are pure functions over bytes, so they
//! can be tested without a network. No input may panic: a reply that cannot be read is an error.

use crate::provider::ProviderError;
use crate::response::{Response, StopReason, Usage};
use crate::strict;
use hypertrial_contracts::Digest;
use serde_json::{Map, Value};
use std::time::Duration;

const MESSAGE: &str = "message";
const SECRET_PREFIX: &str = "sk-ant-";
const TEXT_LIMIT: usize = 500;

/// Parses a 200 reply. `structured` says whether the request asked for JSON, which the answer must then parse as. The
/// model the reply names is returned as an identifier; the gateway decides whether it is the model requested.
pub(super) fn success(
    body: &[u8],
    structured: bool,
    provider_request_id: Option<String>,
    key: &str,
) -> Result<Response, ProviderError> {
    if leaks(&String::from_utf8_lossy(body), key) {
        return Err(unsafe_reply(body));
    }
    let root: Value =
        strict::parse(body).map_err(|flaw| malformed(strict::reply_reason(flaw), None, None))?;
    if value_has_key(&root, key) {
        return Err(unsafe_reply(body));
    }
    let object = root
        .as_object()
        .ok_or_else(|| malformed("the reply is not a JSON object", None, None))?;
    let usage_read = usage(object.get("usage"));
    let reported = usage_read.as_ref().ok().copied();

    if object.get("type").and_then(Value::as_str) != Some(MESSAGE) {
        return Err(malformed("the reply is not a message", reported, None));
    }
    let message_id = identifier(
        &text_field(object, "id")
            .ok_or_else(|| malformed("the message has no id", reported, None))?,
        key,
    );
    let model = identifier(
        &text_field(object, "model")
            .ok_or_else(|| malformed("the message names no model", reported, None))?,
        key,
    );
    let fail = |reason: &'static str| malformed(reason, reported, Some(model.clone()));
    match object.get("stop_reason").and_then(Value::as_str) {
        Some("end_turn") => {}
        Some("refusal") => {
            return Err(ProviderError::Refused {
                usage: reported,
                model: Some(model),
            });
        }
        Some("max_tokens") => {
            return Err(ProviderError::Truncated {
                usage: reported,
                model: Some(model),
            });
        }
        _ => return Err(fail("the reply stopped for an unexpected reason")),
    }
    let usage = usage_read.map_err(|reason| malformed(reason, None, Some(model.clone())))?;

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
            // Thinking is skipped: it never reaches the text, and its contents are not parsed or stored. The key and
            // strict-parse rules above already applied to the whole body, thinking included.
            (Some("thinking" | "redacted_thinking"), _) => {}
            _ => return Err(fail("the message has a content block that is not text")),
        }
    }
    if text.is_empty() {
        return Err(fail("the message has no non-empty text"));
    }
    if leaks(&text, key) {
        return Err(unsafe_reply(body));
    }
    let json = if structured {
        let parsed: Value =
            strict::parse_str(&text).map_err(|flaw| fail(strict::answer_reason(flaw)))?;
        if value_has_key(&parsed, key) {
            return Err(unsafe_reply(body));
        }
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
        model,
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
    let message = if leaks(&String::from_utf8_lossy(body), key) {
        INVALID.to_owned()
    } else {
        error_message(status, body, key)
    };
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

/// Whether `text` contains the key. An empty key matches nothing.
fn leaks(text: &str, key: &str) -> bool {
    !key.is_empty() && text.contains(key)
}

/// Whether any string in the value, or any object key, contains the key. Checks the decoded strings, so an escaped key
/// is found as well as a literal one.
fn value_has_key(value: &Value, key: &str) -> bool {
    match value {
        Value::String(text) => leaks(text, key),
        Value::Array(items) => items.iter().any(|item| value_has_key(item, key)),
        Value::Object(map) => map
            .iter()
            .any(|(name, item)| leaks(name, key) || value_has_key(item, key)),
        _ => false,
    }
}

/// A reply that contains the configured key is refused, and its content is dropped. Its usage is still read, so the
/// attempt is charged as an answered reply.
fn unsafe_reply(body: &[u8]) -> ProviderError {
    let usage = strict::parse(body)
        .ok()
        .and_then(|root| usage(root.get("usage")).ok());
    ProviderError::Malformed {
        reason: "the reply contains the configured key",
        usage,
        model: None,
    }
}

fn malformed(reason: &'static str, usage: Option<Usage>, model: Option<String>) -> ProviderError {
    ProviderError::Malformed {
        reason,
        usage,
        model,
    }
}

/// The value used in place of a provider-supplied string that does not match the strict pattern.
pub(crate) const INVALID: &str = "invalid";
const IDENTIFIER_LIMIT: usize = 128;

/// Accepts a provider-supplied identifier (message id, model, request id) only when it is short, made of ASCII letters,
/// digits and `_ - . :`, and free of the key and the key prefix. Anything else is replaced by `invalid`.
pub(crate) fn identifier(text: &str, key: &str) -> String {
    let strict = !text.is_empty()
        && text.len() <= IDENTIFIER_LIMIT
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
        && !text.contains(SECRET_PREFIX)
        && (key.is_empty() || !text.contains(key));
    if strict {
        text.to_owned()
    } else {
        INVALID.to_owned()
    }
}

/// Free text from a provider, such as an error message: scrubbed of the key, then kept only when it is printable ASCII
/// with no key or key prefix left. Anything else is replaced by `invalid`.
fn plain_text(text: &str, key: &str) -> String {
    let scrubbed = scrub(text, key);
    let strict = scrubbed.bytes().all(|b| (b' '..=b'~').contains(&b))
        && !scrubbed.contains(SECRET_PREFIX)
        && (key.is_empty() || !scrubbed.contains(key));
    if strict { scrubbed } else { INVALID.to_owned() }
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

/// The message of an error reply. Provider text reaches the message only when the body parses strictly, and the parsed
/// value holds no key in any decoded string or object key. Any other body gives a fixed phrase with the status, the
/// length and the digest of the body, so no body text is echoed.
fn error_message(status: u16, body: &[u8], key: &str) -> String {
    let unreadable = || {
        format!(
            "the provider returned HTTP {status} with a body that cannot be read ({} bytes, digest {})",
            body.len(),
            Digest::of_bytes(body)
        )
    };
    let Ok(value) = strict::parse(body) else {
        return unreadable();
    };
    if value_has_key(&value, key) {
        return INVALID.to_owned();
    }
    match value.pointer("/error/message").and_then(Value::as_str) {
        Some(text) => plain_text(text, key),
        None => format!("the provider returned HTTP {status} without an error message"),
    }
}

/// Removes the key and anything shaped like one, then shortens the text.
fn scrub(text: &str, key: &str) -> String {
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
            let _ = success(&bytes, structured, None, "");
        }

        #[test]
        fn arbitrary_json_never_panics_the_success_parser(
            value in json_value(),
            structured in any::<bool>(),
        ) {
            let bytes = serde_json::to_vec(&value).expect("JSON encodes");
            let _ = success(&bytes, structured, None, "");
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
        let response = success(body, false, Some("r".to_owned()), "").expect("parses");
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
        assert!(success(body, true, None, "").is_ok());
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

#[cfg(test)]
mod key_echo_tests {
    use super::*;

    const KEY: &str = "sk-ant-api03-FAKE-TEST-KEY-0123456789";

    fn reply(id: &str, model: &str, stop: &str) -> Vec<u8> {
        format!(
            r#"{{"id":"{id}","type":"message","model":"{model}","content":[{{"type":"text","text":"hi"}}],"stop_reason":"{stop}","usage":{{"input_tokens":3,"output_tokens":1}}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn a_key_in_a_provider_identifier_refuses_the_whole_reply() {
        let with_key = format!("msg_{KEY}");
        assert_eq!(identifier(&with_key, KEY), INVALID);
        for body in [
            reply(&with_key, "claude-haiku-5-5", "end_turn"),
            reply("msg_1", &format!("claude-{KEY}"), "end_turn"),
            reply("msg_1", &format!("claude-{KEY}"), "refusal"),
        ] {
            let refused = success(&body, false, None, KEY).expect_err("refused");
            assert!(
                matches!(refused, ProviderError::Malformed { usage: Some(_), .. }),
                "{refused:?}"
            );
            assert!(!format!("{refused:?} {refused}").contains(KEY));
        }
    }

    #[test]
    fn a_key_in_an_error_is_scrubbed_and_never_shown() {
        let json = format!(r#"{{"error":{{"message":"bad key {KEY}"}}}}"#);
        let error = failure(400, json.as_bytes(), None, KEY);
        assert!(!format!("{error:?} {error}").contains(KEY));

        let raw = failure(500, KEY.as_bytes(), None, KEY);
        assert!(!format!("{raw:?} {raw}").contains(KEY));
    }

    #[test]
    fn a_plausible_identifier_is_kept_and_a_malformed_one_is_not() {
        assert_eq!(identifier("req_abc-1.2:3", KEY), "req_abc-1.2:3");
        assert_eq!(identifier("has space", KEY), INVALID);
        assert_eq!(identifier("", KEY), INVALID);
        assert_eq!(identifier(&"a".repeat(129), KEY), INVALID);
    }

    fn reply_with_text(text: &str) -> Vec<u8> {
        let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
        format!(
            r#"{{"id":"msg_1","type":"message","model":"claude-haiku-5-5","content":[{{"type":"text","text":"{escaped}"}}],"stop_reason":"end_turn","usage":{{"input_tokens":3,"output_tokens":1}}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn a_key_in_reply_text_or_a_structured_string_refuses_the_reply() {
        let plain = reply_with_text(&format!("answer {KEY}"));
        let refused = success(&plain, false, None, KEY).expect_err("refused");
        assert!(
            matches!(
                refused,
                ProviderError::Malformed {
                    usage: Some(_),
                    model: None,
                    ..
                }
            ),
            "{refused:?}"
        );
        assert!(!format!("{refused:?} {refused}").contains(KEY));

        let structured = reply_with_text(&format!(r#"{{"answer": "{KEY}"}}"#));
        assert!(success(&structured, true, None, KEY).is_err());

        // The key written with a JSON escape: the raw bytes do not contain it, the decoded answer does.
        let escaped = format!("\\u0073{}", &KEY[1..]);
        let body = reply_with_text(&format!(r#"{{"answer": "{escaped}"}}"#));
        assert!(!String::from_utf8_lossy(&body).contains(KEY));
        let refused = success(&body, true, None, KEY).expect_err("refused");
        assert!(!format!("{refused:?} {refused}").contains(KEY));
    }
}

#[cfg(test)]
mod strict_tests {
    use super::*;
    use crate::strict::MAX_DEPTH;

    const MODEL: &str = "claude-haiku-5-5";
    const USAGE: &str = r#"{"input_tokens":3,"output_tokens":1}"#;

    /// A 200 reply whose one text block is `text`, with `usage` as the raw JSON of the usage object.
    fn reply(text: &str, usage: &str) -> Vec<u8> {
        let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
        format!(
            r#"{{"id":"msg_1","type":"message","model":"claude-haiku-5-5","content":[{{"type":"text","text":"{escaped}"}}],"stop_reason":"end_turn","usage":{usage}}}"#
        )
        .into_bytes()
    }

    fn nested(depth: usize) -> String {
        format!("{}0{}", "[".repeat(depth), "]".repeat(depth))
    }

    #[test]
    fn a_duplicate_key_at_the_top_level_is_malformed_and_its_usage_is_not_read() {
        let body = format!(
            r#"{{"id":"msg_1","id":"msg_2","type":"message","model":"claude-haiku-5-5","content":[{{"type":"text","text":"hi"}}],"stop_reason":"end_turn","usage":{USAGE}}}"#
        );
        let error = success(body.as_bytes(), false, None, "").expect_err("refused");
        assert_eq!(
            error,
            ProviderError::Malformed {
                reason: "the reply repeats an object key",
                usage: None,
                model: None,
            }
        );
    }

    #[test]
    fn a_duplicate_key_nested_in_the_reply_is_malformed_and_its_usage_is_not_read() {
        let in_usage = reply(
            "hi",
            r#"{"input_tokens":3,"input_tokens":9,"output_tokens":1}"#,
        );
        let in_block = format!(
            r#"{{"id":"msg_1","type":"message","model":"claude-haiku-5-5","content":[{{"type":"text","type":"text","text":"hi"}}],"stop_reason":"end_turn","usage":{USAGE}}}"#
        );
        for body in [in_usage, in_block.into_bytes()] {
            let error = success(&body, false, None, "").expect_err("refused");
            assert_eq!(
                error,
                ProviderError::Malformed {
                    reason: "the reply repeats an object key",
                    usage: None,
                    model: None,
                }
            );
        }
    }

    #[test]
    fn a_duplicate_key_in_the_structured_answer_is_malformed_and_keeps_the_usage() {
        let top = reply(r#"{"answer":true,"answer":false}"#, USAGE);
        let nested = reply(r#"{"outer":{"k":[{"x":1,"x":2}]}}"#, USAGE);
        for body in [top, nested] {
            let error = success(&body, true, None, "").expect_err("refused");
            assert_eq!(
                error,
                ProviderError::Malformed {
                    reason: "the structured answer repeats an object key",
                    usage: Some(Usage {
                        input_tokens: 3,
                        output_tokens: 1,
                        ..Usage::default()
                    }),
                    model: Some(MODEL.to_owned()),
                }
            );
        }
    }

    #[test]
    fn free_text_is_not_parsed_so_its_keys_are_not_checked() {
        let text = r#"{"a":1,"a":2}"#;
        let response = success(&reply(text, USAGE), false, None, "").expect("free text parses");
        assert_eq!(response.text, text, "the text is kept exactly");
        assert_eq!(response.json, None);
    }

    #[test]
    fn a_structured_answer_nested_to_the_bound_parses_and_one_deeper_is_refused() {
        let response = success(&reply(&nested(MAX_DEPTH), USAGE), true, None, "")
            .expect("a structured answer at the bound parses");
        assert_eq!(response.text, nested(MAX_DEPTH));
        assert!(response.json.is_some());

        let error = success(&reply(&nested(MAX_DEPTH + 1), USAGE), true, None, "")
            .expect_err("one level past the bound is refused");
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
    fn a_reply_nested_past_the_bound_is_malformed_and_its_usage_is_not_read() {
        let body = format!(
            r#"{{"id":"msg_1","type":"message","model":"claude-haiku-5-5","extra":{},"content":[{{"type":"text","text":"hi"}}],"stop_reason":"end_turn","usage":{USAGE}}}"#,
            nested(MAX_DEPTH)
        );
        let error = success(body.as_bytes(), false, None, "").expect_err("refused");
        assert_eq!(
            error,
            ProviderError::Malformed {
                reason: "the reply nests too deeply",
                usage: None,
                model: None,
            }
        );
    }

    #[test]
    fn a_valid_structured_answer_keeps_its_exact_text_and_its_parse() {
        let text = r#"{"answer": true, "note": "a\"b", "n": 1.50}"#;
        let response = success(&reply(text, USAGE), true, None, "").expect("parses");
        assert_eq!(response.text, text);
        assert_eq!(
            response.json,
            Some(serde_json::json!({"answer": true, "note": "a\"b", "n": 1.5}))
        );
    }

    #[test]
    fn a_duplicate_key_in_an_error_body_keeps_the_status_class() {
        let body = br#"{"error":{"message":"first","message":"second"}}"#;
        let error = failure(400, body, None, "");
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
    }
}

#[cfg(test)]
mod thinking_tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "sk-ant-api03-FAKE-TEST-KEY-0123456789";
    const MODEL: &str = "claude-haiku-5-5";
    const USAGE: &str = r#"{"input_tokens":3,"output_tokens":1}"#;

    /// A 200 reply whose `content` array holds `blocks`, the raw JSON of its elements.
    fn reply(blocks: &str) -> Vec<u8> {
        reply_with(blocks, "end_turn")
    }

    /// The same reply, with the given `stop_reason`.
    fn reply_with(blocks: &str, stop: &str) -> Vec<u8> {
        format!(
            r#"{{"id":"msg_1","type":"message","model":"claude-haiku-5-5","content":[{blocks}],"stop_reason":"{stop}","usage":{USAGE}}}"#
        )
        .into_bytes()
    }

    fn billed() -> Option<Usage> {
        Some(Usage {
            input_tokens: 3,
            output_tokens: 1,
            ..Usage::default()
        })
    }

    #[test]
    fn an_empty_thinking_block_before_the_text_is_skipped() {
        let body = reply(
            r#"{"type":"thinking","thinking":"","signature":"sig_1"},{"type":"text","text":"{\"answer\":\"yes\",\"n\":3}"}"#,
        );
        let response = success(&body, true, None, KEY).expect("the thinking block is skipped");
        assert_eq!(response.text, r#"{"answer":"yes","n":3}"#);
        assert_eq!(response.json, Some(json!({"answer": "yes", "n": 3})));
    }

    #[test]
    fn text_around_thinking_blocks_is_joined_in_order() {
        let body = reply(
            r#"{"type":"thinking","thinking":"first","signature":"s1"},{"type":"text","text":"a"},{"type":"thinking","thinking":"second","signature":"s2"},{"type":"text","text":"b"}"#,
        );
        let response = success(&body, false, None, KEY).expect("parses");
        assert_eq!(response.text, "ab");
    }

    #[test]
    fn a_redacted_thinking_block_is_skipped_and_its_data_is_not_kept() {
        let body = reply(
            r#"{"type":"redacted_thinking","data":"opaque-data"},{"type":"text","text":"hi"}"#,
        );
        let response = success(&body, false, None, KEY).expect("the redacted block is skipped");
        assert_eq!(response.text, "hi");
        assert!(!response.text.contains("opaque-data"));
    }

    #[test]
    fn a_thinking_block_holding_the_key_refuses_the_reply() {
        // The key is written with a JSON escape, so the raw bytes do not contain it but the decoded string does.
        let escaped = format!("\\u0073{}", &KEY[1..]);
        let body = reply(&format!(
            r#"{{"type":"thinking","thinking":"{escaped}","signature":"s"}},{{"type":"text","text":"hi"}}"#
        ));
        assert!(!String::from_utf8_lossy(&body).contains(KEY));
        let refused = success(&body, false, None, KEY).expect_err("refused");
        assert_eq!(
            refused,
            ProviderError::Malformed {
                reason: "the reply contains the configured key",
                usage: billed(),
                model: None,
            }
        );
        assert!(!format!("{refused:?} {refused}").contains(KEY));
    }

    #[test]
    fn a_duplicate_key_inside_a_thinking_block_is_still_malformed() {
        let body = reply(
            r#"{"type":"thinking","thinking":"a","thinking":"b","signature":"s"},{"type":"text","text":"hi"}"#,
        );
        let refused = success(&body, false, None, KEY).expect_err("refused");
        assert_eq!(
            refused,
            ProviderError::Malformed {
                reason: "the reply repeats an object key",
                usage: None,
                model: None,
            }
        );
    }

    #[test]
    fn a_tool_use_block_is_still_refused() {
        let body = reply(
            r#"{"type":"tool_use","id":"toolu_1","name":"read","input":{}},{"type":"text","text":"hi"}"#,
        );
        let refused = success(&body, false, None, KEY).expect_err("refused");
        assert_eq!(
            refused,
            ProviderError::Malformed {
                reason: "the message has a content block that is not text",
                usage: billed(),
                model: Some(MODEL.to_owned()),
            }
        );
    }

    #[test]
    fn a_raw_key_in_a_thinking_block_or_in_redacted_data_refuses_the_reply() {
        let in_thinking = reply(&format!(
            r#"{{"type":"thinking","thinking":"{KEY}","signature":"s"}},{{"type":"text","text":"hi"}}"#
        ));
        let in_redacted = reply(&format!(
            r#"{{"type":"redacted_thinking","data":"{KEY}"}},{{"type":"text","text":"hi"}}"#
        ));
        for body in [in_thinking, in_redacted] {
            // The raw bytes hold the key, so the whole-body check refuses the reply before the blocks are read.
            assert!(String::from_utf8_lossy(&body).contains(KEY));
            let refused = success(&body, false, None, KEY).expect_err("refused");
            assert_eq!(
                refused,
                ProviderError::Malformed {
                    reason: "the reply contains the configured key",
                    usage: billed(),
                    model: None,
                }
            );
            assert!(!format!("{refused:?} {refused}").contains(KEY));
        }
    }

    #[test]
    fn a_max_tokens_stop_whose_content_is_only_thinking_is_truncated_with_its_usage() {
        let body = reply_with(
            r#"{"type":"thinking","thinking":"","signature":"s"}"#,
            "max_tokens",
        );
        let error = success(&body, false, None, KEY).expect_err("truncated");
        assert_eq!(
            error,
            ProviderError::Truncated {
                usage: billed(),
                model: Some(MODEL.to_owned()),
            }
        );
    }

    #[test]
    fn a_structured_reply_whose_only_thinking_holds_json_is_refused_and_not_parsed() {
        // The JSON sits in a thinking block, so it is not the answer: with no text block the reply is refused.
        let body = reply(
            r#"{"type":"thinking","thinking":"{\"answer\":\"yes\",\"n\":3}","signature":"s"}"#,
        );
        let refused = success(&body, true, None, KEY).expect_err("refused");
        assert_eq!(
            refused,
            ProviderError::Malformed {
                reason: "the message has no non-empty text",
                usage: billed(),
                model: Some(MODEL.to_owned()),
            }
        );
    }

    #[test]
    fn a_reply_with_only_thinking_blocks_is_malformed_and_keeps_its_usage() {
        // Every request needs non-empty text, so a reply with no text block is refused, and its usage is charged.
        let body = reply(
            r#"{"type":"thinking","thinking":"","signature":"s"},{"type":"redacted_thinking","data":"d"}"#,
        );
        let refused = success(&body, true, None, KEY).expect_err("refused");
        assert_eq!(
            refused,
            ProviderError::Malformed {
                reason: "the message has no non-empty text",
                usage: billed(),
                model: Some(MODEL.to_owned()),
            }
        );
    }
}
