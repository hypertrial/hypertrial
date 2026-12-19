//! The transfer log. Before every attempt to send, the gateway writes an intent: what the attempt will send, where, and
//! the most it can cost. After the attempt, it writes an outcome. A refused call writes one outcome and no intent.
//!
//! The crate writes events to a [`TransferSink`] the caller supplies. It does no file I/O of its own. The
//! [`JsonLinesSink`] writes to any `std::io::Write`. [`spend_so_far`] reads a log back and returns what it charges, so a
//! restarted run can start from the spend already recorded.

use crate::request::Included;
use crate::response::Usage;
use hypertrial_contracts::{Cost, Digest, RecordId, Text};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;
use std::sync::{Mutex, PoisonError};

/// Why an attempt failed, as recorded in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    /// The request was rejected or could not be encoded.
    InvalidRequest,
    /// The key was refused.
    Auth,
    /// The provider rate-limited the call.
    RateLimited,
    /// The provider was overloaded.
    Overloaded,
    /// Any other HTTP status.
    Api,
    /// The model refused to answer.
    Refused,
    /// The answer stopped at the output limit.
    Truncated,
    /// The reply could not be parsed, did not match the schema, or named another model.
    Malformed,
    /// The attempt ran past its time limit.
    Timeout,
    /// The connection failed.
    Transport,
}

/// Why a call was refused before any send.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalReason {
    /// A declared inclusion is not allowed by the caller's rule.
    NotAllowed,
    /// The model has no price.
    UnknownModel,
}

/// How an attempt, or a refused call, ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The attempt returned an answer that passed every check.
    Succeeded,
    /// The attempt failed.
    Failed(FailureClass),
    /// The call was refused before any send.
    Refused(RefusalReason),
    /// The worst-case cost exceeded what remained, so nothing was sent.
    BudgetStopped,
}

/// Written before an attempt is sent. It names what the attempt will send, where, and the most it can cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TransferIntent {
    /// The caller's identifier for the call.
    pub call_id: RecordId,
    /// The attempt number, from 1.
    pub attempt: u32,
    /// The caller's timestamp.
    pub recorded_at: String,
    /// The provider's name.
    pub provider: String,
    /// The host, and port if not the default, the request is sent to.
    pub destination: String,
    /// The model, as requested.
    pub model: Text,
    /// The prompt version.
    pub prompt_version: Text,
    /// The digest of the exact bytes to be sent.
    pub request_digest: Digest,
    /// The length of those bytes.
    pub request_bytes: u64,
    /// The worst-case cost of this attempt, reserved from the budget. It is charged if no outcome follows.
    pub reserved: Cost,
    /// The sources the request includes.
    pub inclusions: Vec<Included>,
}

/// Written after an attempt, or for a call refused before any send (attempt 0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TransferEntry {
    /// The caller's identifier for the call.
    pub call_id: RecordId,
    /// The attempt number, from 1. `0` for a refused call.
    pub attempt: u32,
    /// The wait before this attempt, in milliseconds.
    pub wait_before_ms: u64,
    /// The caller's timestamp.
    pub recorded_at: String,
    /// The provider's name.
    pub provider: String,
    /// The host, and port if not the default, the request is sent to.
    pub destination: String,
    /// The model, as requested.
    pub model: Text,
    /// The prompt version.
    pub prompt_version: Text,
    /// The digest of the exact bytes sent.
    pub request_digest: Digest,
    /// The length of those bytes.
    pub request_bytes: u64,
    /// The sources the request includes.
    pub inclusions: Vec<Included>,
    /// The provider's request id, when the reply carried one.
    pub provider_request_id: Option<String>,
    /// The digest of the reply, when one arrived.
    pub response_digest: Option<Digest>,
    /// The usage the provider reported, when it did.
    pub usage: Option<Usage>,
    /// The cost charged for this attempt.
    pub cost: Cost,
    /// How the attempt ended.
    pub outcome: Outcome,
}

/// One line of the transfer log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum LogEvent {
    /// Written before an attempt is sent.
    Intent(TransferIntent),
    /// Written after an attempt, or for a refused call.
    Outcome(TransferEntry),
}

/// Where the log goes. The caller supplies it. A sink that cannot record an event returns an error, and the gateway
/// then does not send.
pub trait TransferSink: Send + Sync {
    /// Records one event, or fails.
    fn record(&self, event: &LogEvent) -> Result<(), SinkError>;
}

/// A sink that could not record an event.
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

/// A log that cannot be read as a ledger: an attempt recorded twice, or an outcome with no intent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerError {
    reason: &'static str,
}

impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the transfer log cannot be read as a ledger: {}",
            self.reason
        )
    }
}

impl std::error::Error for LedgerError {}

/// The spend a log records. Each attempt costs its outcome's cost. An attempt with an intent and no outcome, such as one
/// that was sent when the process stopped, costs its reserved worst case. A refused call costs nothing.
///
/// Errors when an attempt has two intents, an attempt has two outcomes, or an outcome has no intent.
pub fn spend_so_far(events: &[LogEvent]) -> Result<Cost, LedgerError> {
    let mut intents: BTreeMap<(&str, u32), u64> = BTreeMap::new();
    let mut outcomes: BTreeMap<(&str, u32), u64> = BTreeMap::new();
    let mut refused_spend: u64 = 0;
    for event in events {
        match event {
            LogEvent::Intent(intent) => {
                let key = (intent.call_id.as_str(), intent.attempt);
                if intents
                    .insert(key, intent.reserved.micro_dollars())
                    .is_some()
                {
                    return Err(LedgerError {
                        reason: "an attempt has two intents",
                    });
                }
            }
            LogEvent::Outcome(entry) => {
                let cost = entry.cost.micro_dollars();
                if entry.attempt == 0 {
                    refused_spend = refused_spend.checked_add(cost).ok_or(LedgerError {
                        reason: "the spend overflows",
                    })?;
                    continue;
                }
                let key = (entry.call_id.as_str(), entry.attempt);
                if outcomes.insert(key, cost).is_some() {
                    return Err(LedgerError {
                        reason: "an attempt has two outcomes",
                    });
                }
            }
        }
    }
    if outcomes.keys().any(|key| !intents.contains_key(key)) {
        return Err(LedgerError {
            reason: "an outcome has no intent",
        });
    }
    let mut total = refused_spend;
    for (key, reserved) in &intents {
        let charged = outcomes.get(key).copied().unwrap_or(*reserved);
        total = total.checked_add(charged).ok_or(LedgerError {
            reason: "the spend overflows",
        })?;
    }
    Ok(Cost::from_micro_dollars(total))
}

/// Keeps events in memory. Tests use it; the gateway's log can also be read back from it.
#[derive(Debug, Default)]
pub struct MemorySink {
    events: Mutex<Vec<LogEvent>>,
}

impl MemorySink {
    /// An empty sink.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every event recorded so far, in order.
    pub fn events(&self) -> Vec<LogEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The outcome entries recorded so far, in order.
    pub fn entries(&self) -> Vec<TransferEntry> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                LogEvent::Outcome(entry) => Some(entry),
                LogEvent::Intent(_) => None,
            })
            .collect()
    }
}

impl TransferSink for MemorySink {
    fn record(&self, event: &LogEvent) -> Result<(), SinkError> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event.clone());
        Ok(())
    }
}

/// Writes one JSON object per line to any writer.
#[derive(Debug)]
pub struct JsonLinesSink<W> {
    writer: Mutex<W>,
}

impl<W: Write + Send> JsonLinesSink<W> {
    /// A sink over `writer`.
    pub fn new(writer: W) -> Self {
        Self {
            writer: Mutex::new(writer),
        }
    }

    /// The writer back, for reading what was written.
    pub fn into_inner(self) -> W {
        self.writer
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl<W: Write + Send> TransferSink for JsonLinesSink<W> {
    fn record(&self, event: &LogEvent) -> Result<(), SinkError> {
        let mut line =
            serde_json::to_vec(event).map_err(|_| SinkError::new("the event cannot be encoded"))?;
        line.push(b'\n');
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        writer
            .write_all(&line)
            .and_then(|()| writer.flush())
            .map_err(|error| SinkError::new(error.kind().to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::Included;

    fn intent(call: &str, attempt: u32, reserved: u64) -> LogEvent {
        LogEvent::Intent(TransferIntent {
            call_id: RecordId::new(call).expect("id"),
            attempt,
            recorded_at: "2026-12-19T10:00:00Z".to_owned(),
            provider: "anthropic".to_owned(),
            destination: "api.anthropic.com".to_owned(),
            model: Text::new("claude-haiku-5-5").expect("model"),
            prompt_version: Text::new("v1").expect("prompt"),
            request_digest: Digest::of_bytes(b"body"),
            request_bytes: 4,
            reserved: Cost::from_micro_dollars(reserved),
            inclusions: vec![Included::Path("src/a.py".to_owned())],
        })
    }

    fn outcome(call: &str, attempt: u32, cost: u64) -> LogEvent {
        LogEvent::Outcome(TransferEntry {
            call_id: RecordId::new(call).expect("id"),
            attempt,
            wait_before_ms: 0,
            recorded_at: "2026-12-19T10:00:00Z".to_owned(),
            provider: "anthropic".to_owned(),
            destination: "api.anthropic.com".to_owned(),
            model: Text::new("claude-haiku-5-5").expect("model"),
            prompt_version: Text::new("v1").expect("prompt"),
            request_digest: Digest::of_bytes(b"body"),
            request_bytes: 4,
            inclusions: Vec::new(),
            provider_request_id: None,
            response_digest: None,
            usage: None,
            cost: Cost::from_micro_dollars(cost),
            outcome: Outcome::Succeeded,
        })
    }

    #[test]
    fn an_intent_without_an_outcome_costs_its_reservation() {
        let events = vec![
            intent("c1", 1, 500),
            outcome("c1", 1, 40),
            intent("c1", 2, 500),
        ];
        assert_eq!(spend_so_far(&events).expect("ledger").micro_dollars(), 540);
    }

    #[test]
    fn a_refused_call_costs_nothing_and_needs_no_intent() {
        let refused = LogEvent::Outcome(TransferEntry {
            attempt: 0,
            outcome: Outcome::Refused(RefusalReason::NotAllowed),
            ..match outcome("c2", 1, 0) {
                LogEvent::Outcome(entry) => entry,
                LogEvent::Intent(_) => unreachable!(),
            }
        });
        assert_eq!(spend_so_far(&[refused]).expect("ledger").micro_dollars(), 0);
    }

    #[test]
    fn an_outcome_without_an_intent_is_an_error() {
        assert!(spend_so_far(&[outcome("c3", 1, 10)]).is_err());
    }

    #[test]
    fn a_duplicate_intent_is_an_error() {
        assert!(spend_so_far(&[intent("c4", 1, 1), intent("c4", 1, 1)]).is_err());
    }

    #[test]
    fn json_lines_write_one_tagged_event_per_line() {
        let sink = JsonLinesSink::new(Vec::new());
        sink.record(&intent("c5", 1, 9)).expect("write");
        let text = String::from_utf8(sink.into_inner()).expect("utf8");
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains(r#""event":"intent""#));
        assert!(text.contains(r#""destination":"api.anthropic.com""#));
    }
}
