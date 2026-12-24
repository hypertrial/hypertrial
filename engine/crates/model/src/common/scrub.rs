//! Text that a provider sent back, made safe to keep: the key check, and the scrubbing of error messages. The rules here
//! hold for every provider, and each one is applied to the secret the attempt was signed with.

use crate::provider::{INVALID, SECRET_PREFIX};
use crate::strict;
use hypertrial_contracts::Digest;
use serde_json::Value;

pub(crate) const TEXT_LIMIT: usize = 500;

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

/// Removes the key and anything shaped like one, then shortens the text.
pub(crate) fn scrub(text: &str, key: &str) -> String {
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
