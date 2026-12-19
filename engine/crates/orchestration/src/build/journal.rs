//! The build's journal, read back on resume. Two kinds of entry go to the store's journal file, and each carries the build's
//! key so that entries of other builds are ignored:
//!
//! - `call`: one model call. An `ok` entry holds the reply, so a resumed build replays it without calling the model. A
//!   `refused` or `failed` entry holds what the attempt cost, under an identifier of its own, so the spend is counted.
//! - `stage`: one completed stage, with the records it wrote and held, its refusals and counts, as canonical JSON.
//!   A resumed build restores these instead of running the stage again, so the identifiers it allocated are reused.
//!
//! A call whose entry was never written (a crash in the middle of it) is not recorded, and its cost is not known. The
//! design's intent journal, which would charge it in full on resume, is not built.

use super::state::{Rejected, StageOut};
use super::{BuildError, Halt, Step};
use crate::store::Journal;
use hypertrial_contracts::{Cost, Record, RecordId, Text};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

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

/// The journal of one build: the replies and costs it has, and the stages it completed.
#[derive(Debug)]
pub struct Log<'a> {
    journal: &'a Journal,
    build: String,
    replies: BTreeMap<String, Reply>,
    attempts: BTreeMap<String, u64>,
    costs: BTreeMap<String, Cost>,
    failed: u64,
    stages: BTreeMap<String, Value>,
}

impl<'a> Log<'a> {
    /// Reads the journal and keeps the entries of the build `build`.
    pub fn open(journal: &'a Journal, build: &str) -> Result<Self, Halt> {
        let mut log = Self {
            journal,
            build: build.to_owned(),
            replies: BTreeMap::new(),
            attempts: BTreeMap::new(),
            costs: BTreeMap::new(),
            failed: 0,
            stages: BTreeMap::new(),
        };
        for entry in journal.entries()? {
            if field(&entry, "build")? != build {
                continue;
            }
            match field(&entry, "entry")? {
                "call" => log.load_call(&entry)?,
                "stage" => {
                    let stage = field(&entry, "stage")?.to_owned();
                    log.stages.entry(stage).or_insert(entry);
                }
                other => return Err(corrupt(&format!("an entry has the kind {other:?}"))),
            }
        }
        Ok(log)
    }

    fn load_call(&mut self, entry: &Value) -> Result<(), Halt> {
        let key = field(entry, "key")?.to_owned();
        match field(entry, "outcome")? {
            "ok" => {
                let info = CallInfo {
                    call: RecordId::new(field(entry, "call")?).map_err(|_| corrupt("a call id"))?,
                    model: Text::new(field(entry, "model")?)
                        .map_err(|_| corrupt("a model name"))?,
                    cost: Cost::parse(field(entry, "cost")?).map_err(|_| corrupt("a cost"))?,
                    prompt_version: Text::new(field(entry, "prompt_version")?)
                        .map_err(|_| corrupt("a prompt version"))?,
                };
                let value = entry
                    .get("reply")
                    .cloned()
                    .ok_or_else(|| corrupt("a reply is missing"))?;
                self.costs.entry(info.call.to_string()).or_insert(info.cost);
                self.replies.entry(key).or_insert(Reply { value, info });
            }
            "refused" | "failed" => {
                let attempt = field(entry, "attempt")?.to_owned();
                let cost = Cost::parse(field(entry, "cost")?).map_err(|_| corrupt("a cost"))?;
                *self.attempts.entry(key).or_insert(0) += 1;
                self.costs.entry(attempt).or_insert(cost);
                self.failed += 1;
            }
            other => return Err(corrupt(&format!("a call has the outcome {other:?}"))),
        }
        Ok(())
    }

    /// The reply recorded for the request `key`, if the call completed.
    pub fn reply(&self, key: &str) -> Option<Reply> {
        self.replies.get(key).cloned()
    }

    /// Records a completed call: its reply and its cost.
    pub fn record_ok(&mut self, key: &str, value: &Value, info: &CallInfo) -> Step<()> {
        let entry = json!({
            "entry": "call",
            "build": self.build,
            "key": key,
            "outcome": "ok",
            "call": info.call.as_str(),
            "model": info.model.as_str(),
            "cost": info.cost.to_string(),
            "prompt_version": info.prompt_version.as_str(),
            "reply": value,
        });
        self.journal.append(&entry)?;
        self.costs.entry(info.call.to_string()).or_insert(info.cost);
        self.replies.insert(
            key.to_owned(),
            Reply {
                value: value.clone(),
                info: info.clone(),
            },
        );
        Ok(())
    }

    /// Records an attempt that was refused or failed. It gets its own identifier, so its cost is counted once.
    pub fn record_attempt(&mut self, key: &str, outcome: &str, cost: Cost) -> Step<()> {
        let number = self.attempts.get(key).copied().unwrap_or(0);
        let attempt = format!("{}-attempt-{number}", &key[..16]);
        let entry = json!({
            "entry": "call",
            "build": self.build,
            "key": key,
            "outcome": outcome,
            "attempt": attempt,
            "cost": cost.to_string(),
        });
        self.journal.append(&entry)?;
        *self.attempts.entry(key.to_owned()).or_insert(0) += 1;
        self.costs.entry(attempt).or_insert(cost);
        self.failed += 1;
        Ok(())
    }

    /// The output of a completed stage, restored from the journal.
    pub fn stage(&self, stage: &str) -> Step<Option<StageOut>> {
        match self.stages.get(stage) {
            Some(entry) => stage_from_json(entry).map(Some),
            None => Ok(None),
        }
    }

    /// Journals a completed stage.
    pub fn record_stage(&mut self, stage: &str, out: &StageOut) -> Step<()> {
        let entry = stage_to_json(&self.build, stage, out)?;
        self.journal.append(&entry)?;
        self.stages.insert(stage.to_owned(), entry);
        Ok(())
    }

    /// The total cost of every call charged to this build, each call identifier counted once.
    pub fn total_cost(&self) -> Cost {
        let micro: u64 = self.costs.values().map(|cost| cost.micro_dollars()).sum();
        Cost::from_micro_dollars(micro)
    }

    /// The number of calls charged, failed and refused calls included.
    pub fn charged_calls(&self) -> u64 {
        u64::try_from(self.costs.len()).unwrap_or(u64::MAX)
    }

    /// The number of attempts that were refused or failed.
    pub fn failed_calls(&self) -> u64 {
        self.failed
    }
}

fn field<'a>(entry: &'a Value, name: &str) -> Result<&'a str, Halt> {
    entry
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| corrupt(&format!("an entry lacks the text field `{name}`")))
}

fn corrupt(reason: &str) -> Halt {
    Halt::Failed(BuildError::Journal(reason.to_owned()))
}

fn records_json(records: &[Record]) -> Result<Vec<Value>, Halt> {
    records
        .iter()
        .map(|record| {
            serde_json::to_value(record).map_err(|_| corrupt("a record cannot be encoded"))
        })
        .collect()
}

fn records_from(value: Option<&Value>) -> Result<Vec<Record>, Halt> {
    let items = value
        .and_then(Value::as_array)
        .ok_or_else(|| corrupt("a stage lacks its record list"))?;
    items
        .iter()
        .map(|item| Record::from_value(item).map_err(|_| corrupt("a stored record is not valid")))
        .collect()
}

/// The journal entry of a completed stage.
fn stage_to_json(build: &str, stage: &str, out: &StageOut) -> Step<Value> {
    let mut entry = Map::new();
    entry.insert("entry".to_owned(), json!("stage"));
    entry.insert("build".to_owned(), json!(build));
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

/// The stage output a journal entry holds.
fn stage_from_json(entry: &Value) -> Step<StageOut> {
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
