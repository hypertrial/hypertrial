//! Text that a provider sent back, made safe to keep: the key check, and the scrubbing of error messages. The rules here
//! hold for every provider, and each one is applied to the secret the attempt was signed with.

use crate::provider::{INVALID, SECRET_PREFIX};
use crate::strict;
use hypertrial_contracts::Digest;
use serde_json::Value;

pub(crate) const TEXT_LIMIT: usize = 500;
/// The start of a key of either provider. Anything with the Anthropic form of it is a key whatever follows.
const GENERIC_PREFIX: &str = "sk-";
/// The fewest characters after `sk-` that make a run a key, when it does not start with the Anthropic prefix.
const GENERIC_RUN: usize = 16;

/// Whether `text` contains the key. An empty key matches nothing.
pub(crate) fn leaks(text: &str, key: &str) -> bool {
    !key.is_empty() && text.contains(key)
}

/// Whether any string in the value, or any object key, contains the key. Checks the decoded strings, so an escaped key
/// is found as well as a literal one.
pub(crate) fn value_has_key(value: &Value, key: &str) -> bool {
    match value {
        Value::String(text) => leaks(text, key),
        Value::Array(items) => items.iter().any(|item| value_has_key(item, key)),
        Value::Object(map) => map
            .iter()
            .any(|(name, item)| leaks(name, key) || value_has_key(item, key)),
        _ => false,
    }
}

/// The phrase of a reply that contains the configured key.
pub(crate) const KEY_REASON: &str = "the reply contains the configured key";

/// The value used in place of a provider-supplied string that does not match the strict pattern.
/// Free text from a provider, such as an error message: scrubbed of the key, then kept only when it is printable ASCII
/// with no key or key prefix left. Anything else is replaced by `invalid`.
pub(crate) fn plain_text(text: &str, key: &str) -> String {
    let scrubbed = scrub(text, key);
    let strict = scrubbed.bytes().all(|b| (b' '..=b'~').contains(&b))
        && !scrubbed.contains(SECRET_PREFIX)
        && (key.is_empty() || !scrubbed.contains(key));
    if strict { scrubbed } else { INVALID.to_owned() }
}

/// The message of an error reply. Provider text reaches the message only when the body parses strictly, and the parsed
/// value holds no key in any decoded string or object key. Any other body gives a fixed phrase with the status, the
/// length and the digest of the body, so no body text is echoed.
pub(crate) fn error_message(status: u16, body: &[u8], key: &str) -> String {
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

/// Replaces each thing shaped like a key with `[redacted]`. That is the Anthropic prefix with the run after it, and any
/// `sk-` that does not follow a letter or digit when at least 16 letters, digits, `-` or `_` follow it. A run is one
/// character class, so the text after the key is cut with it.
pub(crate) fn redact_shapes(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while let Some(found) = text[at..].find(GENERIC_PREFIX) {
        let start = at + found;
        let after = start + GENERIC_PREFIX.len();
        let run = bytes[after..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'-' || **b == b'_')
            .count();
        let anthropic = text[start..].starts_with(SECRET_PREFIX);
        let word_before = start > 0 && bytes[start - 1].is_ascii_alphanumeric();
        if anthropic || (!word_before && run >= GENERIC_RUN) {
            out.push_str(&text[copied..start]);
            out.push_str("[redacted]");
            copied = after + run;
            at = copied;
        } else {
            at = after;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Removes the key and anything shaped like one, then shortens the text.
pub(crate) fn scrub(text: &str, key: &str) -> String {
    let without_key = if key.is_empty() {
        text.to_owned()
    } else {
        text.replace(key, "[redacted]")
    };
    let scrubbed = redact_shapes(&without_key);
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

    #[test]
    fn a_key_of_either_provider_is_redacted_and_other_text_is_kept() {
        assert_eq!(
            redact_shapes("ant sk-ant-api03-ABCDEFGH and sk-proj-ABCDEFGHIJKLMNOPQR end"),
            "ant [redacted] and [redacted] end"
        );
        // A run of fewer than 16 characters is not a key unless it has the Anthropic prefix.
        assert_eq!(redact_shapes("sk-short-1"), "sk-short-1");
        // An `sk-` that follows a letter or digit is part of a word.
        assert_eq!(
            redact_shapes("risk-ABCDEFGHIJKLMNOPQRSTUV"),
            "risk-ABCDEFGHIJKLMNOPQRSTUV"
        );
        assert_eq!(redact_shapes("é sk-ABCDEFGHIJKLMNOPQRSTUV"), "é [redacted]");
    }
}
