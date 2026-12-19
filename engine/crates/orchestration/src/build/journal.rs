//! The build's journals. A build keeps two files in its run directory, `targets/<target>/runs/<build key>/`:
//!
//! - `journal.jsonl`: the store's typed journal. Each model call writes an `Intent` before it is made, and a `Transfer`
//!   after it. The costs, and the number of each call, are read from here. An intent with no transfer is an interrupted
//!   call: it is charged its worst case, and it is not replayed.
//! - `index.jsonl`: this build's index, canonical JSON, one entry per line. It names the run, each completed call's reply
//!   (stored as a log), each refused or failed attempt, and each completed stage (stored as a log). A resumed build reads
//!   it, so a completed call or stage is not asked again.
//!
//! Lines split on `\n` only. A torn last line is refused, because a crash in the middle of an append must not be read as
//! a completed entry.

use super::state::{Rejected, StageOut};
use super::{BuildError, Halt, Step};
use crate::store::{Journal, JournalEntry, TransferOutcome};
use hypertrial_contracts::{Cost, Digest, Record, RecordId, Text};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The file name of the typed journal inside a run directory.
pub const JOURNAL_FILE: &str = "journal.jsonl";
/// The file name of the build's index inside a run directory.
pub const INDEX_FILE: &str = "index.jsonl";

/// Who answered a model call, what it cost, and the prompt version it ran under. Provenance is made from these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallInfo {
    /// The model call's identifier.
    pub call: RecordId,
    /// The model that answered.
    pub model: Text,
    /// What the call cost.
    pub cost: Cost,
    /// The prompt version the call ran under.
    pub prompt_version: Text,
}

/// A model reply that completed a call, with its provenance.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// The reply, as JSON. It is validated before use.
    pub value: Value,
    /// Who answered and what it cost.
    pub info: CallInfo,
}

/// What the typed journal says about the build's calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    /// The calls begun: one per intent, whatever became of it.
    pub attempted: u64,
    /// The calls charged a cost: a transfer with a positive charge, or an interrupted call with a positive worst case.
    pub billed: u64,
    /// The calls whose transfer is not a reply.
    pub failed: u64,
    /// The total spend: each call's charge, or its worst case when it was interrupted.
    pub spent: Cost,
    /// The number of the next call. Calls of a build are numbered from 1 in the order they begin.
    pub next: u64,
}

impl Ledger {
    /// Reads the typed journal. An intent is matched with its transfer by call identifier. A transfer with no intent, or
    /// two intents with one identifier, is refused.
    pub fn read(journal: &Journal) -> Step<Self> {
        let mut intents: BTreeMap<RecordId, Cost> = BTreeMap::new();
        let mut transfers: BTreeMap<RecordId, (TransferOutcome, Cost)> = BTreeMap::new();
        for entry in journal
            .entries()
            .map_err(|error| corrupt(&error.to_string()))?
        {
            match entry {
                JournalEntry::Intent {
                    call, worst_case, ..
                } => {
                    if intents.insert(call.clone(), worst_case).is_some() {
                        return Err(corrupt(&format!("call {call} has two intents")));
                    }
                }
                JournalEntry::Transfer {
                    call,
                    outcome,
                    charged,
                    ..
                } => {
                    if transfers.insert(call.clone(), (outcome, charged)).is_some() {
                        return Err(corrupt(&format!("call {call} has two transfers")));
                    }
                }
            }
        }
        let mut spent = 0_u64;
        let mut billed = 0_u64;
        let mut failed = 0_u64;
        for (call, worst) in &intents {
            let amount = match transfers.get(call) {
                Some((outcome, charged)) => {
                    if *outcome != TransferOutcome::Replied {
                        failed += 1;
                    }
                    *charged
                }
                None => *worst,
            };
            spent += amount.micro_dollars();
            if amount.micro_dollars() > 0 {
                billed += 1;
            }
        }
        if let Some(call) = transfers.keys().find(|call| !intents.contains_key(*call)) {
            return Err(corrupt(&format!(
                "call {call} has a transfer and no intent"
            )));
        }
        let attempted = count(intents.len());
        Ok(Self {
            attempted,
            billed,
            failed,
            spent: Cost::from_micro_dollars(spent),
            next: attempted + 1,
        })
    }
}

/// The build's index. Its entries are read when it is opened, and each new entry is appended and synced.
#[derive(Debug)]
pub struct Index {
    path: PathBuf,
    run: Option<RecordId>,
    replies: BTreeMap<String, (RecordId, Digest)>,
    stages: BTreeMap<String, Digest>,
}

impl Index {
    /// Reads the index at `path`. A missing file is an empty index.
    pub fn open(path: &Path) -> Step<Self> {
        let mut index = Self {
            path: path.to_owned(),
            run: None,
            replies: BTreeMap::new(),
            stages: BTreeMap::new(),
        };
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(index),
            Err(error) => return Err(corrupt(&format!("reading the index: {error}"))),
        };
        if bytes.is_empty() {
            return Ok(index);
        }
        if !bytes.ends_with(b"\n") {
            return Err(corrupt("the index's last line is torn"));
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| corrupt("the index is not UTF-8"))?;
        for line in text.split_terminator('\n') {
            let entry: Value =
                serde_json::from_str(line).map_err(|_| corrupt("an index line is not JSON"))?;
            index.load(&entry)?;
        }
        Ok(index)
    }

    fn load(&mut self, entry: &Value) -> Step<()> {
        match field(entry, "kind")? {
            "run" => {
                let run =
                    RecordId::new(field(entry, "run")?).map_err(|_| corrupt("a run identifier"))?;
                if self.run.replace(run).is_some() {
                    return Err(corrupt("the index names two runs"));
                }
            }
            "reply" => {
                let key = field(entry, "key")?.to_owned();
                let call = RecordId::new(field(entry, "call")?)
                    .map_err(|_| corrupt("a call identifier"))?;
                let log =
                    Digest::from_hex(field(entry, "log")?).map_err(|_| corrupt("a log digest"))?;
                if self.replies.insert(key.clone(), (call, log)).is_some() {
                    return Err(corrupt(&format!("request {key} has two replies")));
                }
            }
            "stage" => {
                let stage = field(entry, "stage")?.to_owned();
                let log =
                    Digest::from_hex(field(entry, "log")?).map_err(|_| corrupt("a log digest"))?;
                if self.stages.insert(stage.clone(), log).is_some() {
                    return Err(corrupt(&format!("stage {stage} is complete twice")));
                }
            }
            other => return Err(corrupt(&format!("an index entry has the kind {other:?}"))),
        }
        Ok(())
    }

    /// Appends one entry and syncs it.
    pub fn append(&mut self, entry: &Value) -> Step<()> {
        let mut line = serde_json_canonicalizer::to_vec(entry)
            .map_err(|error| BuildError::Invariant(error.to_string()))?;
        line.push(b'\n');
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|error| corrupt(&format!("opening the index: {error}")))?;
        file.write_all(&line)
            .and_then(|()| file.sync_all())
            .map_err(|error| corrupt(&format!("writing the index: {error}")))?;
        self.load(entry)
    }

    /// The run this build belongs to, once it has one.
    pub fn run(&self) -> Option<&RecordId> {
        self.run.as_ref()
    }

    /// The reply recorded for the request `key`: its call identifier and the log that holds its provenance and value.
    pub fn reply(&self, key: &str) -> Option<(RecordId, Digest)> {
        self.replies.get(key).cloned()
    }

    /// The log of a completed stage.
    pub fn stage(&self, stage: &str) -> Option<Digest> {
        self.stages.get(stage).copied()
    }
}

/// The payload of a reply log: what the reply provenance needs, and the reply itself.
pub fn reply_payload(value: &Value, info: &CallInfo) -> Value {
    json!({
        "call": info.call.as_str(),
        "model": info.model.as_str(),
        "cost": info.cost.to_string(),
        "prompt_version": info.prompt_version.as_str(),
        "value": value,
    })
}

/// The reply and its provenance, from a reply log's payload.
pub fn reply_from_payload(bytes: &[u8]) -> Step<Reply> {
    let payload: Value =
        serde_json::from_slice(bytes).map_err(|_| corrupt("a reply log is not JSON"))?;
    let info = CallInfo {
        call: RecordId::new(field(&payload, "call")?).map_err(|_| corrupt("a call identifier"))?,
        model: Text::new(field(&payload, "model")?).map_err(|_| corrupt("a model name"))?,
        cost: Cost::parse(field(&payload, "cost")?).map_err(|_| corrupt("a cost"))?,
        prompt_version: Text::new(field(&payload, "prompt_version")?)
            .map_err(|_| corrupt("a prompt version"))?,
    };
    let value = payload
        .get("value")
        .cloned()
        .ok_or_else(|| corrupt("a reply log lacks its value"))?;
    Ok(Reply { value, info })
}

/// The journal entry an attempt's transfer is written as.
pub fn transfer(
    call: &RecordId,
    stage: &str,
    model: &str,
    outcome: TransferOutcome,
    charged: Cost,
) -> Step<JournalEntry> {
    Ok(JournalEntry::Transfer {
        call: call.clone(),
        stage: Text::new(stage).map_err(|_| BuildError::Invariant(format!("stage {stage:?}")))?,
        model: Text::new(model).map_err(|_| BuildError::Invariant(format!("model {model:?}")))?,
        outcome,
        charged,
    })
}

fn field<'a>(entry: &'a Value, name: &str) -> Step<&'a str> {
    entry
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| corrupt(&format!("an entry lacks the text field `{name}`")))
}

fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

fn corrupt(reason: &str) -> Halt {
    Halt::Failed(BuildError::Journal(reason.to_owned()))
}

fn records_json(records: &[Record]) -> Step<Vec<Value>> {
    records
        .iter()
        .map(|record| {
            serde_json::to_value(record).map_err(|_| corrupt("a record cannot be encoded"))
        })
        .collect()
}

fn records_from(value: Option<&Value>) -> Step<Vec<Record>> {
    let items = value
        .and_then(Value::as_array)
        .ok_or_else(|| corrupt("a stage lacks its record list"))?;
    items
        .iter()
        .map(|item| Record::from_value(item).map_err(|_| corrupt("a stored record is not valid")))
        .collect()
}

/// The stage output as canonical JSON, for its log.
pub fn stage_to_json(stage: &str, out: &StageOut) -> Step<Value> {
    let mut entry = Map::new();
    entry.insert("stage".to_owned(), json!(stage));
    entry.insert(
        "written".to_owned(),
        Value::Array(records_json(&out.written)?),
    );
    entry.insert("held".to_owned(), Value::Array(records_json(&out.held)?));
    entry.insert(
        "rejected".to_owned(),
        serde_json::to_value(&out.rejected).map_err(|_| corrupt("a refusal cannot be encoded"))?,
    );
    entry.insert(
        "counts".to_owned(),
        serde_json::to_value(&out.counts).map_err(|_| corrupt("a count cannot be encoded"))?,
    );
    entry.insert("uncovered".to_owned(), json!(out.uncovered));
    Ok(Value::Object(entry))
}

/// The stage output a stage log holds.
pub fn stage_from_json(bytes: &[u8]) -> Step<StageOut> {
    let entry: Value =
        serde_json::from_slice(bytes).map_err(|_| corrupt("a stage log is not JSON"))?;
    let rejected: Vec<Rejected> =
        serde_json::from_value(entry.get("rejected").cloned().unwrap_or(Value::Null))
            .map_err(|_| corrupt("a stage's refusals are not valid"))?;
    let counts = serde_json::from_value(entry.get("counts").cloned().unwrap_or(Value::Null))
        .map_err(|_| corrupt("a stage's counts are not valid"))?;
    let uncovered: Vec<String> =
        serde_json::from_value(entry.get("uncovered").cloned().unwrap_or(Value::Null))
            .map_err(|_| corrupt("a stage's uncovered claims are not valid"))?;
    Ok(StageOut {
        written: records_from(entry.get("written"))?,
        held: records_from(entry.get("held"))?,
        rejected,
        counts,
        uncovered,
    })
}
