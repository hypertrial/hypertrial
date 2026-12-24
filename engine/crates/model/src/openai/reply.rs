//! Turns a Responses API reply into a [`Response`] or a [`ProviderError`]. These are pure functions over the final response
//! and the bytes of the reply, so they can be tested without a network. No input may panic.
//!
//! The model is checked by the gateway, which accepts the requested id or one the price table lists. The tier and the
//! status are checked here, and a reply that fails the tier is malformed with no usage, so it is charged the worst case.

use super::stream::{Final, Terminal};
use crate::common::scrub::{KEY_REASON, error_message, leaks, value_has_key};
use crate::provider::{INVALID, ProviderError, ReplyFacts, identifier};
use crate::response::{Response, StopReason, Usage};
use crate::strict;
use serde_json::{Map, Value};
use std::time::Duration;

/// The only service tier the prices in the table are for.
const SERVICE_TIER: &str = "default";

/// Judges the final response of a stream. `structured` says whether the request asked for JSON, which the answer must
/// then parse as. The order of the checks is the one the model README gives: the tier and the model first, then the key,
/// the status, the trailing events, and the outcome.
pub(super) fn judge(
    terminal: &Terminal,
    structured: bool,
    facts: &ReplyFacts,
    key: &str,
) -> Result<Response, ProviderError> {
    let response = &terminal.response;
    let model = response
        .get("model")
        .and_then(Value::as_str)
        .map(|model| identifier(model, key));
    let usage_read = usage(response.get("usage"));
    let reported = usage_read.as_ref().ok().copied();
    // The tier and the model come first. A reply that fails the tier has no usage that can be trusted.
    if response.get("service_tier").and_then(Value::as_str) != Some(SERVICE_TIER) {
        return Err(malformed(
            "the reply's service tier is not default",
            None,
            model,
        ));
    }
    let Some(model) = model else {
        return Err(malformed("the reply names no model", None, None));
    };
    if terminal.leaked {
        return Err(malformed(KEY_REASON, reported, Some(model)));
    }
    if response.get("status").and_then(Value::as_str) != Some(terminal.kind.status()) {
        return Err(malformed(
            "the reply's status does not match its event",
            None,
            Some(model),
        ));
    }
    if terminal.trailing {
        return Err(malformed(
            "a stream event follows the final one",
            reported,
            Some(model),
        ));
    }
    match terminal.kind {
        Final::Failed => Err(malformed("the response failed", reported, Some(model))),
        Final::Incomplete => {
            let reason = response
                .get("incomplete_details")
                .and_then(|details| details.get("reason"))
                .and_then(Value::as_str);
            match reason {
                Some("max_output_tokens") => Err(ProviderError::Truncated {
                    usage: reported,
                    model: Some(model),
                }),
                Some("content_filter") => Err(ProviderError::Refused {
                    usage: reported,
                    model: Some(model),
                }),
                _ => Err(malformed(
                    "the response stopped for an unexpected reason",
                    reported,
                    Some(model),
                )),
            }
        }
        Final::Completed => complete(response, structured, facts, key, model, usage_read),
    }
}

/// The answer of a completed response, checked as the Claude reply is.
fn complete(
    response: &Map<String, Value>,
    structured: bool,
    facts: &ReplyFacts,
    key: &str,
    model: String,
    usage_read: Result<Usage, &'static str>,
) -> Result<Response, ProviderError> {
    let usage = usage_read.map_err(|reason| malformed(reason, None, Some(model.clone())))?;
    let fail = |reason: &'static str| malformed(reason, Some(usage), Some(model.clone()));
    let text = match answer_text(response.get("output")) {
        Ok(text) => text,
        Err(Answer::Refused) => {
            return Err(ProviderError::Refused {
                usage: Some(usage),
                model: Some(model),
            });
        }
        Err(Answer::Malformed(reason)) => return Err(fail(reason)),
    };
    if leaks(&text, key) {
        return Err(malformed(KEY_REASON, Some(usage), Some(model)));
    }
    let json = if structured {
        let parsed: Value =
            strict::parse_str(&text).map_err(|flaw| fail(strict::answer_reason(flaw)))?;
        if value_has_key(&parsed, key) {
            return Err(malformed(KEY_REASON, Some(usage), Some(model)));
        }
        Some(parsed)
    } else {
        None
    };
    let message_id = response
        .get("id")
        .and_then(Value::as_str)
        .map(|id| identifier(id, key))
        .ok_or_else(|| fail("the response has no id"))?;
    Ok(Response {
        text,
        json,
        stop_reason: StopReason::EndTurn,
        usage,
        provider_request_id: facts.provider_request_id().cloned(),
        message_id,
        model,
        response_digest: facts.response_digest(),
        response_bytes: facts.response_bytes(),
    })
}

/// Why the answer of a completed response is not one: a refusal, or a fixed phrase.
enum Answer {
    Refused,
    Malformed(&'static str),
}

/// The answer text: exactly one message, whose parts are all `output_text` and are joined in order. Reasoning items are
/// skipped. A refusal part is a refusal, and any other item or part is malformed.
fn answer_text(output: Option<&Value>) -> Result<String, Answer> {
    let items = output
        .and_then(Value::as_array)
        .ok_or(Answer::Malformed("the reply has no output"))?;
    let mut messages = 0;
    let mut text = String::new();
    for item in items {
        match item.get("type").and_then(Value::as_str) {
            Some("reasoning") => {}
            Some("message") => {
                messages += 1;
                if messages > 1 {
                    return Err(Answer::Malformed("the answer has more than one message"));
                }
                let parts = item
                    .get("content")
                    .and_then(Value::as_array)
                    .ok_or(Answer::Malformed("the answer message has no content"))?;
                for part in parts {
                    match part.get("type").and_then(Value::as_str) {
                        Some("output_text") => {
                            let piece = part
                                .get("text")
                                .and_then(Value::as_str)
                                .ok_or(Answer::Malformed("the answer text is missing"))?;
                            text.push_str(piece);
                        }
                        Some("refusal") => return Err(Answer::Refused),
                        _ => {
                            return Err(Answer::Malformed(
                                "the answer has a content part that is not text",
                            ));
                        }
                    }
                }
            }
            _ => {
                return Err(Answer::Malformed(
                    "the reply has an output item that is not a message",
                ));
            }
        }
    }
    if messages == 0 {
        return Err(Answer::Malformed("the reply has no message"));
    }
    if text.is_empty() {
        return Err(Answer::Malformed("the answer is empty"));
    }
    Ok(text)
}

/// The usage of a reply. `input_tokens` includes the cached and the written tokens, so the uncached input is what is
/// left after them. A detail that is absent or null is zero. Details above the total are malformed.
fn usage(value: Option<&Value>) -> Result<Usage, &'static str> {
    const COUNT: &str = "the usage has a missing or malformed count";
    let object = value
        .and_then(Value::as_object)
        .ok_or("the reply has no usage")?;
    let input = object
        .get("input_tokens")
        .and_then(Value::as_u64)
        .ok_or(COUNT)?;
    let output = object
        .get("output_tokens")
        .and_then(Value::as_u64)
        .ok_or(COUNT)?;
    let details = match object.get("input_tokens_details") {
        None | Some(Value::Null) => None,
        Some(Value::Object(details)) => Some(details),
        Some(_) => return Err(COUNT),
    };
    let detail = |name: &str| match details.and_then(|details| details.get(name)) {
        None | Some(Value::Null) => Ok(0),
        Some(count) => count.as_u64().ok_or(COUNT),
    };
    let cached = detail("cached_tokens")?;
    let written = detail("cache_write_tokens")?;
    let uncached = input
        .checked_sub(cached.saturating_add(written))
        .ok_or("the usage has more cached tokens than input tokens")?;
    Ok(Usage {
        input_tokens: uncached,
        output_tokens: output,
        cache_write_tokens: written,
        cache_read_tokens: cached,
    })
}

fn malformed(reason: &'static str, usage: Option<Usage>, model: Option<String>) -> ProviderError {
    ProviderError::Malformed {
        reason,
        usage,
        model,
    }
}

/// Maps a non-200 reply to an error. The provider's message is scrubbed of the key and shortened. A 429 is a spending
/// limit when its error type or code says the account is out of credit, and a rate limit otherwise. A 503 is retried
/// unless the reply says `x-should-retry: false`.
pub(super) fn failure(
    status: u16,
    body: &[u8],
    retry_after: Option<Duration>,
    retry_refused: bool,
    key: &str,
) -> ProviderError {
    let message = if leaks(&String::from_utf8_lossy(body), key) {
        INVALID.to_owned()
    } else {
        error_message(status, body, key)
    };
    let (kind, code) = error_kind_and_code(body);
    match status {
        400 | 404 | 413 | 422 => ProviderError::InvalidRequest {
            status: Some(status),
            message,
        },
        401 | 403 => ProviderError::Auth { status, message },
        429 if spend_limit(kind.as_deref(), code.as_deref()) => {
            ProviderError::SpendLimit { message }
        }
        429 => ProviderError::RateLimited {
            retry_after,
            message,
        },
        503 if !retry_refused => ProviderError::Overloaded { message },
        _ => ProviderError::Api { status, message },
    }
}

/// The `error.type` and `error.code` of a body that parses strictly. Only their names are compared, never shown.
fn error_kind_and_code(body: &[u8]) -> (Option<String>, Option<String>) {
    let Ok(root) = strict::parse(body) else {
        return (None, None);
    };
    let field = |name: &str| {
        root.pointer(&format!("/error/{name}"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    (field("type"), field("code"))
}

/// Whether a 429's type or code says the account is out of credit or at a spending limit. A code that ends in
/// `_limit_exceeded` is one, except the rate limit's own code.
fn spend_limit(kind: Option<&str>, code: Option<&str>) -> bool {
    kind == Some("insufficient_quota")
        || code == Some("credit_balance_exhausted")
        || code
            .is_some_and(|code| code.ends_with("_limit_exceeded") && code != "rate_limit_exceeded")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spend_limit_is_a_quota_type_or_a_limit_code_but_not_the_rate_limit() {
        assert!(spend_limit(Some("insufficient_quota"), None));
        assert!(spend_limit(None, Some("credit_balance_exhausted")));
        assert!(spend_limit(None, Some("monthly_limit_exceeded")));
        assert!(!spend_limit(None, Some("rate_limit_exceeded")));
        assert!(!spend_limit(Some("requests"), None));
    }

    #[test]
    fn cached_and_written_tokens_come_out_of_the_input() {
        let value = serde_json::json!({
            "input_tokens": 100,
            "output_tokens": 7,
            "input_tokens_details": {"cached_tokens": 30, "cache_write_tokens": null},
        });
        let usage = usage(Some(&value)).expect("reads");
        assert_eq!(usage.input_tokens, 70);
        assert_eq!(usage.cache_read_tokens, 30);
        assert_eq!(usage.cache_write_tokens, 0);
        assert_eq!(usage.output_tokens, 7);
    }

    #[test]
    fn details_above_the_total_are_malformed() {
        let value = serde_json::json!({
            "input_tokens": 10,
            "output_tokens": 1,
            "input_tokens_details": {"cached_tokens": 8, "cache_write_tokens": 4},
        });
        assert!(usage(Some(&value)).is_err());
    }
}
