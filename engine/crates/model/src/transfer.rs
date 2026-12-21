//! The transfer log. Before every attempt to send, the gateway writes an intent and syncs it: what the attempt will send,
//! where, and the most it can cost. After the attempt, it writes an outcome. A refused call writes one outcome, with
//! attempt 0 and the refusal reason, and no intent.
//!
//! The crate writes events to a [`TransferSink`] the caller supplies. [`JsonLinesSink`] writes to any writer that can
//! sync, and refuses every write after the first failure. [`read_log`] reads a log back strictly, and [`spend_so_far`]
//! returns what the log charges, so a restarted run can start from the spend already recorded.

use crate::request::Included;
use crate::response::Usage;
use hypertrial_contracts::{Cost, Digest, RecordId, Text};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::sync::{Mutex, PoisonError};

/// Why an attempt failed, as recorded in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    /// The request was rejected or could not be encoded.
    InvalidRequest,
    /// The attempt's credential could not be read, so the attempt was not sent.
    CredentialUnreadable,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalReason {
    /// The request is invalid as written, such as an unsupported schema keyword.
    InvalidRequest,
    /// The call id was already used by this gateway or in its log.
    DuplicateCallId,
    /// A declared source is not allowed by the caller's rule.
    NotAllowed,
    /// The model has no price.
    UnknownModel,
    /// The worst case could not be computed within the arithmetic bounds.
    Unpriceable,
}

/// How an attempt, or a refused call, ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The provider reported more tokens than the reservation bound allowed. The actual cost was recorded, and the
    /// budget is exhausted.
    BoundExceeded,
}

/// Something sent besides the request's parts, declared by its digest and length: the system text, or the schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declared {
    /// The SHA-256 of the exact bytes.
    #[serde(deserialize_with = "de_digest")]
    pub digest: Digest,
    /// The length of the bytes.
    pub bytes: u64,
}

impl Declared {
    /// The declaration of `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            digest: Digest::of_bytes(bytes),
            bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        }
    }
}

/// Written before an attempt is sent and synced. It names what the attempt will send, where, and the most it can cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferIntent {
    /// The caller's identifier for the call.
    #[serde(deserialize_with = "de_record_id")]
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
    #[serde(deserialize_with = "de_text")]
    pub model: Text,
    /// The prompt version.
    #[serde(deserialize_with = "de_text")]
    pub prompt_version: Text,
    /// The digest of the exact body to be sent.
    #[serde(deserialize_with = "de_digest")]
    pub request_digest: Digest,
    /// The length of the body.
    pub request_bytes: u64,
    /// The system text sent with the body, declared by digest and length.
    pub system: Declared,
    /// The schema the answer must follow, as the caller wrote it, declared by digest and length.
    #[serde(default)]
    pub schema: Option<Declared>,
    /// The worst-case cost of this attempt, reserved from the budget. It is charged if no outcome follows.
    #[serde(deserialize_with = "de_cost")]
    pub reserved: Cost,
    /// The sources the request includes.
    #[serde(deserialize_with = "de_inclusions")]
    pub inclusions: Vec<Included>,
}

/// Written after an attempt, or for a call refused before any send (attempt 0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferEntry {
    /// The caller's identifier for the call.
    #[serde(deserialize_with = "de_record_id")]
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
    #[serde(deserialize_with = "de_text")]
    pub model: Text,
    /// The prompt version.
    #[serde(deserialize_with = "de_text")]
    pub prompt_version: Text,
    /// The digest of the exact body sent. A refusal before encoding records the digest of an empty body.
    #[serde(deserialize_with = "de_digest")]
    pub request_digest: Digest,
    /// The length of the body.
    pub request_bytes: u64,
    /// The system text, declared by digest and length.
    pub system: Declared,
    /// The schema, declared by digest and length.
    #[serde(default)]
    pub schema: Option<Declared>,
    /// The sources the request includes.
    #[serde(deserialize_with = "de_inclusions")]
    pub inclusions: Vec<Included>,
    /// The provider's request id from the reply headers. A value that is not a plausible id is recorded as `invalid`.
    /// It is absent when no HTTP reply arrived or the provider sent no id. The gateway writes it only with a digest,
    /// and [`read_log`] reads it with or without one.
    #[serde(default)]
    pub provider_request_id: Option<String>,
    /// The SHA-256 of the reply body bytes received, when an HTTP reply arrived. A body that could not be read whole
    /// covers the bytes received: a body cut short or timed out after its headers, and a body over the read limit,
    /// which covers the first bytes up to that limit. Its classification is unchanged. Absent when no HTTP reply
    /// arrived. A line written before `response_bytes` existed has a digest and no length, and it reads so.
    #[serde(default, deserialize_with = "de_opt_digest")]
    pub response_digest: Option<Digest>,
    /// The number of reply body bytes that `response_digest` covers. The gateway writes it with the digest, and
    /// [`read_log`] refuses a line with a length and no digest. A line with a digest and no length is a line written
    /// before this field existed, and it reads with `None` here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_bytes: Option<u64>,
    /// The usage the provider reported, when it did.
    #[serde(default)]
    pub usage: Option<Usage>,
    /// The cost charged for this attempt.
    #[serde(deserialize_with = "de_cost")]
    pub cost: Cost,
    /// How the attempt ended.
    pub outcome: Outcome,
    /// The milliseconds the attempt's exchange took, by the gateway's monotonic clock. It is set on every attempt, and
    /// absent on a refused call and a budget stop, which made no exchange. A line written before this field existed
    /// has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    /// For a failed attempt, the fixed phrase that says why, from `ProviderError::phrase`. It holds no provider text.
    /// Absent on every other outcome, and on a line written before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
}

/// A cap set by hand after the budget was exhausted. It sets the cap for the calls that follow, and clears the
/// exhaustion. It spends nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapOverride {
    /// The new cap, in micro-dollars.
    #[serde(deserialize_with = "de_cost")]
    pub cap: Cost,
}

/// The most attempts one call may make. A log that records more attempts is refused.
pub const MAX_ATTEMPTS: u32 = 16;

/// One line of the transfer log: an intent before an attempt, an outcome after it, or a cap set by hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum LogEvent {
    /// Written before an attempt is sent.
    Intent(TransferIntent),
    /// Written after an attempt, or for a refused call.
    Outcome(TransferEntry),
    /// Written when a cap is set by hand.
    CapOverride(CapOverride),
}

fn de_digest<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Digest, D::Error> {
    let text = String::deserialize(deserializer)?;
    Digest::from_hex(&text).map_err(|_| D::Error::custom("the digest is not valid"))
}

fn de_opt_digest<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Digest>, D::Error> {
    Option::<String>::deserialize(deserializer)?
        .map(|text| {
            Digest::from_hex(&text).map_err(|_| D::Error::custom("the digest is not valid"))
        })
        .transpose()
}

fn de_record_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<RecordId, D::Error> {
    let text = String::deserialize(deserializer)?;
    RecordId::new(&text).map_err(|_| D::Error::custom("the record id is not valid"))
}

fn de_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Text, D::Error> {
    let text = String::deserialize(deserializer)?;
    Text::new(&text).map_err(|_| D::Error::custom("the text is not valid"))
}

fn de_cost<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Cost, D::Error> {
    let text = String::deserialize(deserializer)?;
    Cost::parse(&text).map_err(|_| D::Error::custom("the cost is not valid"))
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum IncludedWire {
    Path(String),
    Record(String),
}

fn de_inclusions<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Included>, D::Error> {
    Vec::<IncludedWire>::deserialize(deserializer)?
        .into_iter()
        .map(|wire| match wire {
            IncludedWire::Path(path) => Ok(Included::Path(path)),
            IncludedWire::Record(id) => RecordId::new(&id)
                .map(Included::Record)
                .map_err(|_| D::Error::custom("the record id is not valid")),
        })
        .collect()
}

/// Where the log goes. The caller supplies it. A sink that cannot record an event returns an error, and the gateway
/// then does not send, or does not continue.
pub trait TransferSink: Send + Sync {
    /// Records one event, or fails. An intent must be durable when this returns `Ok`.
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

/// A log that cannot be read as a ledger, or whose directory cannot be synced. The reasons are: an intent with attempt
/// number zero; an attempt with two intents or two outcomes; an outcome with no intent; an attempt number above the
/// retry limit; a file that cannot be opened or read; a line that is not a valid entry; and a directory that cannot be
/// synced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerError {
    reason: &'static str,
    /// The operating system error behind the failure, when there is one.
    kind: Option<io::ErrorKind>,
}

impl LedgerError {
    /// The log file cannot be opened or read.
    pub(crate) fn unreadable() -> Self {
        Self {
            reason: "the transfer log cannot be opened",
            kind: None,
        }
    }

    /// The log holds a line that is not a valid entry.
    pub(crate) fn invalid_line() -> Self {
        Self {
            reason: "the transfer log holds a line that is not a valid entry",
            kind: None,
        }
    }

    /// The directory that holds the log cannot be synced. `kind` is the operating system's error.
    pub(crate) fn directory_unsynced(kind: io::ErrorKind) -> Self {
        Self {
            reason: "its directory cannot be synced",
            kind: Some(kind),
        }
    }
}

impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the transfer log cannot be read as a ledger: {}",
            self.reason
        )?;
        match self.kind {
            Some(kind) => write!(f, " ({kind:?})"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for LedgerError {}

/// A log file that cannot be read strictly. The line is 1-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogReadError {
    line: usize,
    reason: &'static str,
}

impl LogReadError {
    /// The line that could not be read, from 1.
    pub fn line(&self) -> usize {
        self.line
    }
}

impl fmt::Display for LogReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "transfer log line {}: {}", self.line, self.reason)
    }
}

impl std::error::Error for LogReadError {}

/// Reads a JSON-lines log strictly. Every line must be a complete event with no unknown fields and no object key
/// repeated at any depth, and its nesting is bounded. An outcome that has a reply length has a reply digest, though a
/// digest may stand without a length, as in a line written before the length existed. A final line with no newline is a
/// torn write and is reported, not skipped, and no partial line is merged with the next.
pub fn read_log(text: &str) -> Result<Vec<LogEvent>, LogReadError> {
    let mut events = Vec::new();
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let number = index + 1;
        let Some(body) = line.strip_suffix('\n') else {
            return Err(LogReadError {
                line: number,
                reason: "the final line is torn: it has no newline",
            });
        };
        let value = crate::strict::parse_str(body).map_err(|flaw| LogReadError {
            line: number,
            reason: match flaw {
                crate::strict::Flaw::Syntax => "the line is not a complete, valid event",
                crate::strict::Flaw::DuplicateKey => "the line repeats an object key",
                crate::strict::Flaw::TooDeep => "the line nests too deeply",
            },
        })?;
        let event = serde_json::from_value::<LogEvent>(value).map_err(|_| LogReadError {
            line: number,
            reason: "the line is not a complete, valid event",
        })?;
        if let LogEvent::Outcome(entry) = &event
            && entry.response_digest.is_none()
            && entry.response_bytes.is_some()
        {
            return Err(LogReadError {
                line: number,
                reason: "the reply length has no reply digest",
            });
        }
        events.push(event);
    }
    Ok(events)
}

#[derive(Default)]
struct CallLedger {
    intents: BTreeMap<u32, u64>,
    outcomes: BTreeMap<u32, u64>,
}

/// The spend a log records. Each attempt costs its outcome's cost. An attempt with an intent and no outcome, such as one
/// that was sent when the process stopped, costs its reserved amount. An attempt number missing from a call's sequence
/// costs the largest reserved amount of that call, the worst case. A refused call costs what its outcome records.
///
/// Errors when an attempt has two intents or two outcomes, an outcome has no intent, or an attempt number is zero in an
/// intent.
pub fn spend_so_far(events: &[LogEvent]) -> Result<Cost, LedgerError> {
    let mut calls: BTreeMap<&str, CallLedger> = BTreeMap::new();
    let mut total: u64 = 0;
    for event in events {
        match event {
            LogEvent::CapOverride(_) => {}
            LogEvent::Intent(intent) => {
                if intent.attempt == 0 {
                    return Err(LedgerError {
                        reason: "an intent has attempt number zero",
                        kind: None,
                    });
                }
                let ledger = calls.entry(intent.call_id.as_str()).or_default();
                if ledger
                    .intents
                    .insert(intent.attempt, intent.reserved.micro_dollars())
                    .is_some()
                {
                    return Err(LedgerError {
                        reason: "an attempt has two intents",
                        kind: None,
                    });
                }
            }
            LogEvent::Outcome(entry) if entry.attempt == 0 => {
                total = total.saturating_add(entry.cost.micro_dollars());
            }
            LogEvent::Outcome(entry) => {
                let ledger = calls.entry(entry.call_id.as_str()).or_default();
                if ledger
                    .outcomes
                    .insert(entry.attempt, entry.cost.micro_dollars())
                    .is_some()
                {
                    return Err(LedgerError {
                        reason: "an attempt has two outcomes",
                        kind: None,
                    });
                }
            }
        }
    }
    for ledger in calls.values() {
        if ledger
            .outcomes
            .keys()
            .any(|attempt| !ledger.intents.contains_key(attempt))
        {
            return Err(LedgerError {
                reason: "an outcome has no intent",
                kind: None,
            });
        }
        let last = ledger
            .intents
            .keys()
            .chain(ledger.outcomes.keys())
            .max()
            .copied()
            .unwrap_or(0);
        if last > MAX_ATTEMPTS {
            return Err(LedgerError {
                reason: "an attempt number is above the retry limit",
                kind: None,
            });
        }
        let worst = ledger.intents.values().max().copied().unwrap_or(0);
        for attempt in 1..=last {
            let charged = match (ledger.outcomes.get(&attempt), ledger.intents.get(&attempt)) {
                (Some(cost), _) => *cost,
                (None, Some(reserved)) => *reserved,
                (None, None) => worst,
            };
            total = total.saturating_add(charged);
        }
    }
    Ok(Cost::from_micro_dollars(total))
}

/// A writer that can make what it has written durable.
pub trait SyncWrite: Write {
    /// Asks the operating system to store the written bytes. A writer with no storage has nothing to store.
    fn sync_to_disk(&mut self) -> io::Result<()>;
}

impl SyncWrite for std::fs::File {
    fn sync_to_disk(&mut self) -> io::Result<()> {
        self.sync_all()
    }
}

/// An in-memory writer. Nothing is stored durably, so a log written to it does not survive a crash.
impl SyncWrite for Vec<u8> {
    fn sync_to_disk(&mut self) -> io::Result<()> {
        Ok(())
    }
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
                LogEvent::Intent(_) | LogEvent::CapOverride(_) => None,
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

#[derive(Debug)]
struct Writer<W> {
    writer: W,
    failed: bool,
}

/// Writes one JSON object per line, and syncs each line. After the first failed write it refuses every later write,
/// since a partial line may have reached the writer.
#[derive(Debug)]
pub struct JsonLinesSink<W> {
    state: Mutex<Writer<W>>,
}

impl<W: SyncWrite + Send> JsonLinesSink<W> {
    /// A sink over `writer`.
    pub fn new(writer: W) -> Self {
        Self {
            state: Mutex::new(Writer {
                writer,
                failed: false,
            }),
        }
    }

    /// The writer back, for reading what was written.
    pub fn into_inner(self) -> W {
        self.state
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .writer
    }
}

impl<W: SyncWrite + Send> TransferSink for JsonLinesSink<W> {
    fn record(&self, event: &LogEvent) -> Result<(), SinkError> {
        let mut line =
            serde_json::to_vec(event).map_err(|_| SinkError::new("the event cannot be encoded"))?;
        line.push(b'\n');
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.failed {
            return Err(SinkError::new(
                "an earlier write failed, so this sink refuses further writes",
            ));
        }
        let result = state
            .writer
            .write_all(&line)
            .and_then(|()| state.writer.flush())
            .and_then(|()| state.writer.sync_to_disk());
        result.map_err(|error| {
            state.failed = true;
            SinkError::new(error.kind().to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rid(text: &str) -> RecordId {
        RecordId::new(text).expect("id")
    }

    fn intent(call: &str, attempt: u32, reserved: u64) -> LogEvent {
        LogEvent::Intent(TransferIntent {
            call_id: rid(call),
            attempt,
            recorded_at: "2026-12-19T10:00:00Z".to_owned(),
            provider: "anthropic".to_owned(),
            destination: "api.anthropic.com".to_owned(),
            model: Text::new("claude-haiku-5-5").expect("model"),
            prompt_version: Text::new("v1").expect("prompt"),
            request_digest: Digest::of_bytes(b"body"),
            request_bytes: 4,
            system: Declared::of(b""),
            schema: None,
            reserved: Cost::from_micro_dollars(reserved),
            inclusions: vec![Included::Path("src/a.py".to_owned())],
        })
    }

    fn outcome(call: &str, attempt: u32, cost: u64) -> LogEvent {
        LogEvent::Outcome(TransferEntry {
            call_id: rid(call),
            attempt,
            wait_before_ms: 0,
            recorded_at: "2026-12-19T10:00:00Z".to_owned(),
            provider: "anthropic".to_owned(),
            destination: "api.anthropic.com".to_owned(),
            model: Text::new("claude-haiku-5-5").expect("model"),
            prompt_version: Text::new("v1").expect("prompt"),
            request_digest: Digest::of_bytes(b"body"),
            request_bytes: 4,
            system: Declared::of(b""),
            schema: None,
            inclusions: Vec::new(),
            provider_request_id: None,
            response_digest: None,
            response_bytes: None,
            usage: None,
            cost: Cost::from_micro_dollars(cost),
            outcome: Outcome::Succeeded,
            elapsed_ms: None,
            cause: None,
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
    fn a_missing_attempt_is_charged_the_worst_case_of_its_call() {
        // Attempt 2 has no intent and no outcome, so it is charged the largest reservation of the call.
        let events = vec![
            intent("c1", 1, 300),
            outcome("c1", 1, 10),
            outcome("c1", 3, 20),
            intent("c1", 3, 300),
        ];
        assert_eq!(
            spend_so_far(&events).expect("ledger").micro_dollars(),
            10 + 300 + 20
        );
    }

    #[test]
    fn a_refused_call_costs_nothing_and_needs_no_intent() {
        let refused = LogEvent::Outcome(TransferEntry {
            attempt: 0,
            outcome: Outcome::Refused(RefusalReason::NotAllowed),
            ..match outcome("c2", 1, 0) {
                LogEvent::Outcome(entry) => entry,
                LogEvent::Intent(_) | LogEvent::CapOverride(_) => unreachable!(),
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
    fn json_lines_round_trip_through_the_strict_reader() {
        let sink = JsonLinesSink::new(Vec::new());
        sink.record(&intent("c5", 1, 9)).expect("write");
        sink.record(&outcome("c5", 1, 4)).expect("write");
        let text = String::from_utf8(sink.into_inner()).expect("utf8");
        assert!(text.contains(r#""event":"intent""#));
        assert!(text.contains(r#""destination":"api.anthropic.com""#));
        let events = read_log(&text).expect("strict read");
        assert_eq!(events, vec![intent("c5", 1, 9), outcome("c5", 1, 4)]);
    }

    #[test]
    fn a_reply_length_needs_its_digest_but_a_digest_may_stand_alone() {
        let mut both = match outcome("c11", 1, 4) {
            LogEvent::Outcome(entry) => entry,
            LogEvent::Intent(_) | LogEvent::CapOverride(_) => unreachable!(),
        };
        both.response_digest = Some(Digest::of_bytes(b"reply"));
        both.response_bytes = Some(5);
        let read = |entry: TransferEntry| {
            let line = serde_json::to_string(&LogEvent::Outcome(entry)).expect("encodes");
            read_log(&format!("{line}\n"))
        };
        assert_eq!(
            read(both.clone()).expect("reads"),
            vec![LogEvent::Outcome(both.clone())]
        );

        // A line written before the length existed holds the digest alone, and it reads with no length.
        let mut digest_only = both.clone();
        digest_only.response_bytes = None;
        assert_eq!(
            read(digest_only.clone()).expect("reads"),
            vec![LogEvent::Outcome(digest_only)]
        );

        let mut length_only = both.clone();
        length_only.response_digest = None;
        assert!(read(length_only).is_err(), "a length needs its digest");

        // A request id with no body facts reads: the log holds it whenever the provider sent one.
        let mut id_only = both;
        id_only.response_digest = None;
        id_only.response_bytes = None;
        id_only.provider_request_id = Some("req_1".to_owned());
        assert!(read(id_only).is_ok());
    }

    #[test]
    fn a_line_written_before_the_length_existed_still_reads() {
        // `main` writes an accepted outcome with a reply digest and no length. Its line has no `response_bytes`, so it
        // must read, or a store written by `main` could not be resumed.
        let mut accepted = match outcome("c12", 1, 4) {
            LogEvent::Outcome(entry) => entry,
            LogEvent::Intent(_) | LogEvent::CapOverride(_) => unreachable!(),
        };
        accepted.outcome = Outcome::Succeeded;
        accepted.response_digest = Some(Digest::of_bytes(b"{\"answer\": true}"));
        let line = serde_json::to_string(&LogEvent::Outcome(accepted.clone())).expect("encodes");
        assert!(!line.contains("response_bytes"), "{line}");
        assert_eq!(
            read_log(&format!("{line}\n")).expect("a main-format line reads"),
            vec![LogEvent::Outcome(accepted)]
        );
    }

    #[test]
    fn an_outcome_round_trips_with_and_without_its_optional_fields() {
        // Without the fields, the line is the one a log written before they existed holds, and it reads back as None.
        let bare = outcome("c10", 1, 4);
        let bare_line = serde_json::to_string(&bare).expect("encodes");
        assert!(!bare_line.contains("elapsed_ms"), "{bare_line}");
        assert!(!bare_line.contains("cause"), "{bare_line}");
        assert!(!bare_line.contains("response_bytes"), "{bare_line}");
        assert_eq!(
            read_log(&format!("{bare_line}\n")).expect("reads"),
            vec![bare]
        );

        let mut timed = match outcome("c10", 1, 4) {
            LogEvent::Outcome(entry) => entry,
            LogEvent::Intent(_) | LogEvent::CapOverride(_) => unreachable!(),
        };
        timed.outcome = Outcome::Failed(FailureClass::Transport);
        timed.elapsed_ms = Some(1_250);
        timed.cause = Some("the connection was refused".to_owned());
        timed.response_digest = Some(Digest::of_bytes(b"reply"));
        timed.response_bytes = Some(42);
        let timed = LogEvent::Outcome(timed);
        let timed_line = serde_json::to_string(&timed).expect("encodes");
        assert!(timed_line.contains(r#""elapsed_ms":1250"#), "{timed_line}");
        assert!(
            timed_line.contains(r#""response_bytes":42"#),
            "{timed_line}"
        );
        assert!(
            timed_line.contains(r#""cause":"the connection was refused""#),
            "{timed_line}"
        );
        assert_eq!(
            read_log(&format!("{timed_line}\n")).expect("reads"),
            vec![timed]
        );
    }

    #[test]
    fn a_torn_final_line_is_reported_not_skipped() {
        let sink = JsonLinesSink::new(Vec::new());
        sink.record(&intent("c6", 1, 9)).expect("write");
        let mut text = String::from_utf8(sink.into_inner()).expect("utf8");
        text.push_str(r#"{"event":"outcome","call_id":"c6""#);
        let error = read_log(&text).expect_err("torn");
        assert_eq!(error.line(), 2);
    }

    #[test]
    fn an_unknown_field_is_refused() {
        let sink = JsonLinesSink::new(Vec::new());
        sink.record(&intent("c7", 1, 9)).expect("write");
        let text = String::from_utf8(sink.into_inner())
            .expect("utf8")
            .replace("\"attempt\":1", "\"attempt\":1,\"extra\":true");
        assert!(read_log(&text).is_err());
    }

    /// A writer that fails once, after the first line, to test that the sink refuses later writes.
    struct FailsOnce {
        writes: usize,
    }

    impl Write for FailsOnce {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            if self.writes == 2 {
                Err(io::Error::other("disk full"))
            } else {
                Ok(buf.len())
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl SyncWrite for FailsOnce {
        fn sync_to_disk(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn after_one_failed_write_the_sink_refuses_every_later_write() {
        let sink = JsonLinesSink::new(FailsOnce { writes: 0 });
        sink.record(&intent("c8", 1, 9))
            .expect("first write succeeds");
        assert!(sink.record(&outcome("c8", 1, 1)).is_err());
        assert!(sink.record(&intent("c9", 1, 9)).is_err());
    }
}
