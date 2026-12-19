//! The transfer log: one entry for every attempt to send, and one for every refused call.
//!
//! The crate writes entries to a [`TransferSink`] the caller supplies. It does no file I/O of its own. The
//! [`JsonLinesSink`] writes to any `std::io::Write`.

use crate::request::Included;
use crate::response::Usage;
use hypertrial_contracts::{Cost, Digest, RecordId, Text};
use serde::Serialize;
use std::fmt;
use std::io::Write;
use std::sync::{Mutex, PoisonError};

/// The class of a failed attempt, as recorded in the log. It carries no provider text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    /// The request was rejected or could not be encoded.
    InvalidRequest,
    /// The credential was refused.
    Auth,
    /// The rate limit was reached.
    RateLimited,
    /// The provider was overloaded or unavailable.
    Overloaded,
    /// Another HTTP status.
    Api,
    /// The model refused to answer.
    Refused,
    /// The answer reached the output limit.
    Truncated,
    /// The reply could not be used.
    Malformed,
    /// The attempt timed out.
    Timeout,
    /// The connection failed.
    Transport,
}

/// Why a call was refused before any attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalReason {
    /// A declared inclusion is not allowed by the caller's rule.
    NotAllowed,
    /// The model has no price, so its cost cannot be known.
    UnknownModel,
}

/// How an entry ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The attempt got a complete answer.
    Succeeded,
    /// The attempt failed.
    Failed(FailureClass),
    /// The call was refused before any attempt, so nothing was sent.
    Refused(RefusalReason),
    /// The call's worst-case cost exceeded the budget, so nothing was sent.
    BudgetStopped,
}

/// One attempt to send, or one refused call. It records what was sent, by digest and length, never the text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TransferEntry {
    /// The caller's identifier for the call.
    pub call_id: RecordId,
    /// The attempt's number within the call. `0` for a call refused before any attempt.
    pub attempt: u32,
    /// The wait before this attempt, in milliseconds. `0` for the first attempt.
    pub wait_before_ms: u64,
    /// The caller's timestamp for the call.
    pub recorded_at: String,
    /// The provider's name.
    pub provider: String,
    /// The model id.
    pub model: Text,
    /// The prompt version.
    pub prompt_version: Text,
    /// SHA-256 of the exact request body.
    pub request_digest: Digest,
    /// The length of the exact request body in bytes.
    pub request_bytes: u64,
    /// What the caller declared as included in the request.
    pub inclusions: Vec<Included>,
    /// The provider's request identifier, when the reply carried one.
    pub provider_request_id: Option<String>,
    /// SHA-256 of the reply's bytes, when a reply arrived.
    pub response_digest: Option<Digest>,
    /// The usage the attempt reported, when it reported any.
    pub usage: Option<Usage>,
    /// The amount this attempt charged against the budget.
    pub cost: Cost,
    /// How the entry ended.
    pub outcome: Outcome,
}

/// Where transfer entries go. Implementations must be safe to share between threads.
pub trait TransferSink: Send + Sync {
    /// Records one entry. An error means the entry was not kept.
    fn record(&self, entry: &TransferEntry) -> Result<(), SinkError>;
}

/// An entry could not be written. The message names the failure, never the content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkError {
    message: String,
}

impl SinkError {
    /// An error with `message`, for a sink implemented outside this crate.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for SinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the transfer log could not be written: {}", self.message)
    }
}

impl std::error::Error for SinkError {}

/// A sink that keeps entries in memory, for tests and for callers that write the log later.
#[derive(Debug, Default)]
pub struct MemorySink {
    entries: Mutex<Vec<TransferEntry>>,
}

impl MemorySink {
    /// An empty sink.
    pub fn new() -> Self {
        Self::default()
    }

    /// A copy of every entry recorded so far, in order.
    pub fn entries(&self) -> Vec<TransferEntry> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl TransferSink for MemorySink {
    fn record(&self, entry: &TransferEntry) -> Result<(), SinkError> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(entry.clone());
        Ok(())
    }
}

/// A sink that writes one JSON object per line to any writer, flushing after each entry.
#[derive(Debug)]
pub struct JsonLinesSink<W> {
    writer: Mutex<W>,
}

impl<W: Write + Send> JsonLinesSink<W> {
    /// A sink that writes to `writer`.
    pub fn new(writer: W) -> Self {
        Self {
            writer: Mutex::new(writer),
        }
    }

    /// The writer back, once the sink is no longer needed.
    pub fn into_inner(self) -> W {
        self.writer
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl<W: Write + Send> TransferSink for JsonLinesSink<W> {
    fn record(&self, entry: &TransferEntry) -> Result<(), SinkError> {
        let mut line =
            serde_json::to_vec(entry).map_err(|_| SinkError::new("the entry cannot be encoded"))?;
        line.push(b'\n');
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        writer
            .write_all(&line)
            .and_then(|()| writer.flush())
            .map_err(|error| SinkError::new(format!("write failed ({})", error.kind())))
    }
}
