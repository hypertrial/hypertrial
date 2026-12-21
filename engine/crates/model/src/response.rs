//! What a provider returns for one answered request.

use hypertrial_contracts::Digest;
use serde::Serialize;
use serde_json::Value;

/// Why the model stopped. A reply that stopped for any other reason is a [`ProviderError`](crate::ProviderError),
/// so a `Response` always holds a complete answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StopReason {
    /// The model finished its answer.
    EndTurn,
}

/// Tokens billed for one call. Cache tokens are counted apart from input tokens because they are priced apart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    /// Uncached input tokens.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Input tokens written to the prompt cache.
    pub cache_write_tokens: u64,
    /// Input tokens read from the prompt cache.
    pub cache_read_tokens: u64,
}

impl Usage {
    /// Every prompt token: uncached input, cache writes and cache reads. `None` only if the sum overflows.
    pub fn prompt_tokens(&self) -> Option<u64> {
        self.input_tokens
            .checked_add(self.cache_write_tokens)?
            .checked_add(self.cache_read_tokens)
    }
}

/// One answered request.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    /// The answer's text: every text block of the reply, in order, exactly as the provider sent it once JSON string
    /// escapes are decoded. For a structured request this is the answer JSON. It has already passed the key check and
    /// the strict parse (duplicate keys refused at any depth, nesting bounded), so a caller can parse it again with its own
    /// rules and digest it without re-reading the reply.
    pub text: String,
    /// The answer parsed as JSON under the strict rules, read from `text`. Present when the request asked for structured
    /// output.
    pub json: Option<Value>,
    /// Why the model stopped.
    pub stop_reason: StopReason,
    /// The tokens the call billed.
    pub usage: Usage,
    /// The provider's request identifier from its response headers, when it sent one.
    pub provider_request_id: Option<String>,
    /// The provider's identifier for the message.
    pub message_id: String,
    /// The model the provider says answered. The gateway accepts the reply only when this is the requested model.
    pub model: String,
    /// SHA-256 of the reply's bytes as received.
    pub response_digest: Digest,
    /// The number of the reply's bytes, which `response_digest` covers.
    pub response_bytes: u64,
}

impl Response {
    /// What the reply carried, for the transfer log.
    pub(crate) fn reply_facts(&self) -> crate::provider::ReplyFacts {
        crate::provider::ReplyFacts {
            provider_request_id: self.provider_request_id.clone(),
            response_digest: self.response_digest,
            response_bytes: self.response_bytes,
        }
    }
}
