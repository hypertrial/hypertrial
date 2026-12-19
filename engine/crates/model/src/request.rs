//! The request a caller makes of a provider.

use hypertrial_contracts::{RecordId, Text};
use serde::Serialize;
use serde_json::Value;
use std::fmt;

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The caller.
    User,
    /// The model, in an earlier turn.
    Assistant,
}

/// One turn of the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    /// Who wrote the turn.
    pub role: Role,
    /// The text of the turn. Must not be empty.
    pub content: String,
}

/// Something the caller declares as included in a request. The allow rule checks the declared list before anything
/// is sent, and the transfer log records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Included {
    /// A repository-relative path. It must not be absolute and must not contain `..`.
    Path(String),
    /// A record identifier.
    Record(RecordId),
}

/// A request the caller wants answered.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// The caller's identifier for this call. Records the call writes name it in their provenance.
    pub call_id: RecordId,
    /// The model id, as configured. It must have a price in the price table.
    pub model: Text,
    /// The version of the prompt, recorded in provenance and in the transfer log.
    pub prompt_version: Text,
    /// The system prompt. It is sent only when it is not empty.
    pub system: String,
    /// The conversation, in order. Must not be empty.
    pub messages: Vec<Message>,
    /// A JSON Schema the answer must follow, as a JSON object. `None` asks for free text.
    pub schema: Option<Value>,
    /// The output limit in tokens. Must be at least 1.
    pub max_output_tokens: u32,
    /// What the caller declares as included in this request.
    pub inclusions: Vec<Included>,
    /// The caller's timestamp for the transfer log, such as RFC 3339 text. This crate reads no clock.
    pub recorded_at: String,
}

/// A request that cannot be sent as written. The reason is a fixed phrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidRequest {
    reason: &'static str,
}

impl InvalidRequest {
    /// What the request got wrong, in a fixed phrase.
    pub fn reason(&self) -> &'static str {
        self.reason
    }
}

impl fmt::Display for InvalidRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid request: {}", self.reason)
    }
}

impl std::error::Error for InvalidRequest {}

impl Request {
    /// Checks what must hold before a request can be encoded or sent: at least one message, no empty message, a
    /// positive output limit, a schema that is an object, and a recorded timestamp without control characters.
    pub fn validate(&self) -> Result<(), InvalidRequest> {
        let fail = |reason| Err(InvalidRequest { reason });
        if self.messages.is_empty() {
            return fail("a request needs at least one message");
        }
        if self
            .messages
            .iter()
            .any(|message| message.content.is_empty())
        {
            return fail("a message has no content");
        }
        if self.max_output_tokens == 0 {
            return fail("the output limit must be at least 1 token");
        }
        if self
            .schema
            .as_ref()
            .is_some_and(|schema| !schema.is_object())
        {
            return fail("the schema must be a JSON object");
        }
        if self.recorded_at.is_empty() || self.recorded_at.chars().any(char::is_control) {
            return fail("the timestamp must be non-empty text without control characters");
        }
        Ok(())
    }
}
