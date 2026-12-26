//! The request a caller makes of a provider.

use hypertrial_contracts::{Digest, RecordId, Text};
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

/// A piece of a turn. Free text and included sources are different kinds, so the request can name every source it
/// sends: the declared inclusions are derived from these parts, not written beside them.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Part {
    /// Free prompt text written by the caller. It names no source.
    Text(String),
    /// A source the request includes, with the bytes sent for it.
    Source {
        /// What the bytes are: a repository path or a record.
        source: Included,
        /// The bytes sent. They are encoded after a header that names the source.
        bytes: String,
    },
}

/// Prints lengths and digests, never the text, so a debug print cannot leak a prompt or a source.
impl fmt::Debug for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.debug_struct("Text").field("bytes", &text.len()).finish(),
            Self::Source { source, bytes } => f
                .debug_struct("Source")
                .field("source", source)
                .field("bytes", &bytes.len())
                .field("digest", &Digest::of_bytes(bytes.as_bytes()))
                .finish(),
        }
    }
}

impl Part {
    /// The text this part contributes to the encoded message.
    fn encoded(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Source { source, bytes } => match source {
                Included::Path(path) => format!("--- source path: {path} ---\n{bytes}\n"),
                Included::Record(id) => {
                    format!("--- source record: {} ---\n{bytes}\n", id.as_str())
                }
            },
        }
    }
}

/// One turn of the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    /// Who wrote the turn.
    pub role: Role,
    /// The parts of the turn, in order. Must not be empty.
    pub parts: Vec<Part>,
}

impl Message {
    /// The text sent for this turn: its parts, in order.
    pub fn content(&self) -> String {
        self.parts.iter().map(Part::encoded).collect()
    }
}

/// Something the caller declares as included in a request. The allow rule checks the declared list before anything
/// is sent, and the transfer log records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Included {
    /// A repository-relative path. It must not be absolute and must not contain `..`. The allow rule checks it.
    Path(String),
    /// A record identifier.
    Record(RecordId),
}

/// A request the caller wants answered.
#[derive(Clone, PartialEq)]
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
    /// The output limit in tokens. Must be at least 1 and at most [`MAX_OUTPUT_TOKENS`].
    pub max_output_tokens: u32,
    /// The caller's timestamp for the transfer log, such as RFC 3339 text. This crate reads no clock.
    pub recorded_at: String,
}

/// The largest output limit for a request. A call this long could run past the per-attempt limit. The value is a cap
/// this crate sets, not a figure the API documents.
pub const MAX_OUTPUT_TOKENS: u32 = 16_384;

/// Prints lengths and digests for the system text and the schema, never their contents.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("call_id", &self.call_id)
            .field("model", &self.model)
            .field("prompt_version", &self.prompt_version)
            .field("system_bytes", &self.system.len())
            .field("messages", &self.messages)
            .field(
                "schema_digest",
                &self.schema.as_ref().map(|schema| {
                    Digest::of_bytes(&serde_json::to_vec(schema).unwrap_or_default())
                }),
            )
            .field("max_output_tokens", &self.max_output_tokens)
            .field("recorded_at", &self.recorded_at)
            .finish()
    }
}

/// A request that cannot be sent as written. The reason is a fixed phrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidRequest {
    reason: &'static str,
}

impl InvalidRequest {
    pub(crate) const UNAPPROVED_BODY: Self = Self {
        reason: "encoded request is outside the approved transfer policy",
    };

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
    /// The sources this request includes, in order, derived from its message parts.
    pub fn inclusions(&self) -> Vec<Included> {
        self.messages
            .iter()
            .flat_map(|message| message.parts.iter())
            .filter_map(|part| match part {
                Part::Source { source, .. } => Some(source.clone()),
                Part::Text(_) => None,
            })
            .collect()
    }

    /// Checks what must hold before a request can be encoded or sent: at least one message, no empty turn, no empty
    /// source, a positive output limit within the cap, a schema inside the supported subset, and a recorded timestamp
    /// without control characters.
    pub fn validate(&self) -> Result<(), InvalidRequest> {
        let fail = |reason| Err(InvalidRequest { reason });
        if self.messages.is_empty() {
            return fail("a request needs at least one message");
        }
        for message in &self.messages {
            if message.parts.is_empty() || message.content().is_empty() {
                return fail("a message has no content");
            }
            let empty_source = message
                .parts
                .iter()
                .any(|part| matches!(part, Part::Source { bytes, .. } if bytes.is_empty()));
            if empty_source {
                return fail("an included source has no bytes");
            }
        }
        if self.max_output_tokens == 0 {
            return fail("the output limit must be at least 1 token");
        }
        if self.max_output_tokens > MAX_OUTPUT_TOKENS {
            return fail("the output limit is above the cap");
        }
        if let Some(schema) = &self.schema {
            if !schema.is_object() {
                return fail("the schema must be a JSON object");
            }
            if crate::schema::check_supported(schema).is_err() {
                return fail("the schema uses a keyword outside the supported subset");
            }
        }
        if self.recorded_at.is_empty() || self.recorded_at.chars().any(char::is_control) {
            return fail("the timestamp must be non-empty text without control characters");
        }
        Ok(())
    }
}
