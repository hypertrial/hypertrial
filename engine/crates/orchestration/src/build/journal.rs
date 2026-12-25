//! The build's journals. A build keeps its calls in the store's run directory, `runs/<run>/`, and reaches it only
//! through [`RunDir`]:
//!
//! - `journal.jsonl`: the store's typed journal. Each model call writes an `Intent` before it is made, and a `Transfer`
//!   after it. The costs, and the number of each call, are read from here. An intent with no transfer is an interrupted
//!   call: it is charged its worst case, and it is not replayed.
//! - `index.jsonl`: this build's index, canonical JSON, one entry per line. It names the run and its build key, each
//!   completed call's reply (stored as a log), each refused or failed attempt, and each completed stage (stored as a
//!   log). A resumed build reads it, so a completed call or stage is not asked again.
//!
//! The store owns the file names and the line rules. A torn last line of the index is left out on read, and the next
//! append removes it, which the build reports as a notice. An index line that the build cannot read is a store fault
//! (`BuildError::Store`, with the index's path), as is an entry that breaks the pairing of the journal on write.

use super::state::{Rejected, StageOut};
use super::{BuildError, Halt, Step};
use crate::Error as StoreError;
use crate::identity::model_field;
use crate::store::{IndexRules, JournalEntry, RunDir, TransferOutcome};
use crate::validate::contract::Unsearchable;
use hypertrial_contracts::{Cost, Digest, Record, RecordId, Text};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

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
    /// The calls whose transfer is refused or failed. A call that was not sent (`not_sent`) is not failed.
    pub failed: u64,
    /// The total spend: each call's charge, or its worst case when it was interrupted.
    pub spent: Cost,
    /// The number of the next call. Calls of a run are numbered from 1 in the order they begin.
    pub next: u64,
}

impl Ledger {
    /// Reads the run's journal entries. An intent is matched with its transfer by call identifier. The store refuses a
    /// transfer with no intent, and a second intent or transfer for one call, on write; they are refused here too.
    pub fn read(entries: &[JournalEntry]) -> Step<Self> {
        let mut intents: BTreeMap<RecordId, Cost> = BTreeMap::new();
        let mut transfers: BTreeMap<RecordId, (TransferOutcome, Cost)> = BTreeMap::new();
        for entry in entries {
            match entry {
                JournalEntry::Intent {
                    call, worst_case, ..
                } => {
                    if intents.insert(call.clone(), *worst_case).is_some() {
                        return Err(corrupt(&format!("call {call} has two intents")));
                    }
                }
                JournalEntry::Transfer {
                    call,
                    outcome,
                    charged,
                    ..
                } => {
                    if transfers
                        .insert(call.clone(), (*outcome, *charged))
                        .is_some()
                    {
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
                    if matches!(outcome, TransferOutcome::Refused | TransferOutcome::Failed) {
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

/// The build's index. It is read when the build opens, and each new entry is appended and synced through the run.
#[derive(Debug)]
pub struct Index {
    build: Option<(RecordId, String)>,
    /// The search setting the run was started with, as the run's first line records it.
    search: Option<String>,
    /// The harness digest and the image the run's checks ran under, as its `run` entry names them.
    environment: Option<(String, String)>,
    replies: BTreeMap<String, (RecordId, Digest)>,
    /// The requests whose answer reached the output limit, with the call and the charge of that answer (O87).
    cut: BTreeMap<String, (RecordId, Cost)>,
    stages: BTreeMap<String, Digest>,
    begun: BTreeMap<String, (RecordId, String)>,
    checks: BTreeMap<String, Digest>,
    /// The 1-based index line of each completed check, for a refusal that names the line.
    check_lines: BTreeMap<String, usize>,
    /// The outcome of each completed stub run, by name, with its reason when it has one.
    stubs: BTreeMap<String, (String, Option<String>)>,
    /// The 1-based index line of each completed stub run.
    stub_lines: BTreeMap<String, usize>,
    /// How many index lines have been loaded.
    lines: usize,
    complete: Option<Digest>,
    /// The rules the lines are admitted by, which are the same rules `verify` applies.
    rules: IndexRules,
}

impl Index {
    /// Reads the index of `run`. A run with no index yet has an empty one.
    pub fn open(run: &RunDir<'_>) -> Step<Self> {
        let mut index = Self {
            build: None,
            search: None,
            environment: None,
            replies: BTreeMap::new(),
            cut: BTreeMap::new(),
            stages: BTreeMap::new(),
            begun: BTreeMap::new(),
            checks: BTreeMap::new(),
            check_lines: BTreeMap::new(),
            stubs: BTreeMap::new(),
            stub_lines: BTreeMap::new(),
            lines: 0,
            complete: None,
            rules: IndexRules::default(),
        };
        let path = run.index_path();
        let (lines, _torn) = run.index_lines_tolerant()?;
        for (position, line) in lines.iter().enumerate() {
            let number = position + 1;
            let entry = match serde_json::from_str::<Value>(line) {
                Ok(entry @ Value::Object(_)) => entry,
                _ => {
                    return Err(index_fault(
                        &path,
                        number,
                        "an index line is not a JSON object",
                    ));
                }
            };
            index.load(&entry).map_err(|halt| match halt {
                Halt::Failed(BuildError::Journal(reason)) => index_fault(&path, number, &reason),
                other => other,
            })?;
        }
        Ok(index)
    }

    /// Loads one index line. The rules of the store admit or refuse it first, so the fields read below are of the types the
    /// rules check; a line the rules refuse is a fault in the store, and nothing of it is loaded.
    fn load(&mut self, entry: &Value) -> Step<()> {
        self.rules.admit(entry).map_err(|reason| corrupt(&reason))?;
        self.lines += 1;
        match field(entry, "kind")? {
            "run" => {
                let run =
                    RecordId::new(field(entry, "run")?).map_err(|_| corrupt("a run identifier"))?;
                let key = field(entry, "build")?.to_owned();
                let search = field(entry, "search")?.to_owned();
                self.build = Some((run, key));
                self.search = Some(search);
                let environment = entry.get("environment");
                let harness = environment.and_then(|value| value.get("harness"));
                let image = environment.and_then(|value| value.get("image"));
                self.environment = match (
                    harness.and_then(Value::as_str),
                    image.and_then(Value::as_str),
                ) {
                    (Some(harness), Some(image)) => Some((harness.to_owned(), image.to_owned())),
                    _ => None,
                };
                // The rules admitted the field's shape (O102), so this read cannot fail on a line the index admits.
                if let Some(object) = entry.as_object() {
                    model_field(object).map_err(|reason| corrupt(&reason))?;
                }
            }
            "reply" => {
                let key = field(entry, "key")?.to_owned();
                let call = RecordId::new(field(entry, "call")?)
                    .map_err(|_| corrupt("a call identifier"))?;
                let log =
                    Digest::from_hex(field(entry, "log")?).map_err(|_| corrupt("a log digest"))?;
                self.replies.insert(key, (call, log));
            }
            "truncated" => {
                let key = field(entry, "key")?.to_owned();
                let call = RecordId::new(field(entry, "call")?)
                    .map_err(|_| corrupt("a call identifier"))?;
                let charged =
                    Cost::parse(field(entry, "charged")?).map_err(|_| corrupt("a charge"))?;
                self.cut.insert(key, (call, charged));
            }
            "stage" => {
                let stage = field(entry, "stage")?.to_owned();
                let log =
                    Digest::from_hex(field(entry, "log")?).map_err(|_| corrupt("a log digest"))?;
                self.stages.insert(stage, log);
            }
            "void" => {
                // A reply that a stopped stage refused as a whole is not replayed, and a cut-off answer is not either: the
                // stage is asked again.
                let key = field(entry, "key")?;
                self.replies.remove(key);
                self.cut.remove(key);
            }
            "check_begun" => {
                let check = field(entry, "check")?.to_owned();
                let result = RecordId::new(field(entry, "result")?)
                    .map_err(|_| corrupt("a result identifier"))?;
                let nonce = field(entry, "nonce")?.to_owned();
                self.begun.insert(check, (result, nonce));
            }
            "stub" => {
                let key = field(entry, "key")?.to_owned();
                let outcome = field(entry, "outcome")?.to_owned();
                let reason = entry
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.stubs.insert(key.clone(), (outcome, reason));
                self.stub_lines.insert(key, self.lines);
            }
            "check" => {
                let check = field(entry, "check")?.to_owned();
                let log =
                    Digest::from_hex(field(entry, "log")?).map_err(|_| corrupt("a log digest"))?;
                self.checks.insert(check.clone(), log);
                self.check_lines.insert(check, self.lines);
            }
            "complete" => {
                let network = Digest::from_hex(field(entry, "network")?)
                    .map_err(|_| corrupt("a network digest"))?;
                self.complete = Some(network);
            }
            other => return Err(corrupt(&format!("an index entry has the kind {other:?}"))),
        }
        Ok(())
    }

    /// Appends one entry to the run's index, which syncs it, and then loads it.
    pub fn append(&mut self, run: &RunDir<'_>, entry: &Value) -> Step<()> {
        let bytes = serde_json_canonicalizer::to_vec(entry)
            .map_err(|error| BuildError::Invariant(error.to_string()))?;
        let line =
            String::from_utf8(bytes).map_err(|error| BuildError::Invariant(error.to_string()))?;
        run.append_index(&line)?;
        self.load(entry)
    }

    /// The search setting the run was started with, once the index names it.
    pub fn search(&self) -> Option<&str> {
        self.search.as_deref()
    }

    /// The harness digest and the image the run was started with, once the index names them.
    pub fn environment(&self) -> Option<(&str, &str)> {
        self.environment
            .as_ref()
            .map(|(harness, image)| (harness.as_str(), image.as_str()))
    }

    /// The run this build was started as, and the build key it belongs to, once the index names them.
    pub fn build(&self) -> Option<(&RecordId, &str)> {
        self.build.as_ref().map(|(run, key)| (run, key.as_str()))
    }

    /// Whether the index has no complete line. A run whose index has none never recorded its start.
    pub fn is_empty(&self) -> bool {
        self.lines == 0
    }

    /// The reply recorded for the request `key`: its call identifier and the log that holds its provenance and value.
    pub fn reply(&self, key: &str) -> Option<(RecordId, Digest)> {
        self.replies.get(key).cloned()
    }

    /// The log of a completed stage.
    pub fn stage(&self, stage: &str) -> Option<Digest> {
        self.stages.get(stage).copied()
    }

    /// The call and the charge of the answer to the request `key` that reached the output limit, if there is one (O87).
    pub fn cut(&self, key: &str) -> Option<(RecordId, Cost)> {
        self.cut.get(key).cloned()
    }

    /// Voids the reply or the cut-off answer recorded for the request `key`, if there is one, so that the request is asked
    /// again on resume.
    pub fn void(&mut self, run: &RunDir<'_>, key: &str) -> Step<()> {
        if !self.replies.contains_key(key) && !self.cut.contains_key(key) {
            return Ok(());
        }
        self.append(run, &json!({"kind": "void", "key": key}))
    }

    /// The identifiers a check began with: its result identifier and its nonce. A check that completed is not begun again.
    pub fn begun(&self, check: &str) -> Option<(RecordId, String)> {
        self.begun.get(check).cloned()
    }

    /// The log of a completed check: what it added to the build.
    pub fn check(&self, check: &str) -> Option<Digest> {
        self.checks.get(check).copied()
    }

    /// The index line that completed the check `check`, counting from 1.
    pub fn check_line(&self, check: &str) -> Option<usize> {
        self.check_lines.get(check).copied()
    }

    /// The outcome name and reason of the completed stub run `key`.
    pub fn stub(&self, key: &str) -> Option<(String, Option<String>)> {
        self.stubs.get(key).cloned()
    }

    /// The index line that completed the stub run `key`, counting from 1.
    pub fn stub_line(&self, key: &str) -> Option<usize> {
        self.stub_lines.get(key).copied()
    }

    /// The network digest of a run that completed, which is recorded when its build finished.
    pub fn complete(&self) -> Option<Digest> {
        self.complete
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

/// The unsearchable obligations of a stage log. A log written before O75 has none.
fn unsearchable_from(entry: &Value) -> Step<Vec<(RecordId, Unsearchable)>> {
    let Some(Value::Array(items)) = entry.get("unsearchable") else {
        return Ok(Vec::new());
    };
    items
        .iter()
        .map(|item| {
            let id = item
                .get("obligation")
                .and_then(Value::as_str)
                .ok_or_else(|| corrupt("an unsearchable obligation is not text"))?;
            let id = RecordId::new(id)
                .map_err(|_| corrupt("an unsearchable obligation is not an identifier"))?;
            let rule = serde_json::from_value(item.get("rule").cloned().unwrap_or(Value::Null))
                .map_err(|_| corrupt("an unsearchable rule is not valid"))?;
            Ok((id, rule))
        })
        .collect()
}

/// A list a stage log holds under `name`, which is empty when the log has none.
fn list_from<T: serde::de::DeserializeOwned>(entry: &Value, name: &str) -> Step<Vec<T>> {
    serde_json::from_value(entry.get(name).cloned().unwrap_or_else(|| json!([])))
        .map_err(|_| corrupt(&format!("a stage's {name} is not valid")))
}

/// A value as JSON, for a stage log.
fn json_value<T: serde::Serialize>(value: &T) -> Step<Value> {
    serde_json::to_value(value).map_err(|_| corrupt("a stage's output cannot be encoded"))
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

/// A line of the run's index that the build cannot read. It is a fault in the store, at the index's file, so the command
/// reports it as one, as `verify` and `report` do.
fn index_fault(path: &Path, number: usize, reason: &str) -> Halt {
    Halt::Failed(BuildError::Store(StoreError::Corrupt {
        path: path.to_path_buf(),
        reason: format!("line {number}: {reason}"),
    }))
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
    entry.insert(
        "unsearchable".to_owned(),
        Value::Array(
            out.unsearchable
                .iter()
                .map(|(id, rule)| json!({"obligation": id.to_string(), "rule": rule}))
                .collect(),
        ),
    );
    entry.insert("search".to_owned(), json_value(&out.search)?);
    entry.insert("survivors".to_owned(), json_value(&out.survivors)?);
    entry.insert(
        "search_object".to_owned(),
        out.search_object
            .map_or(Value::Null, |digest| json!(digest.to_string())),
    );
    entry.insert("gaps".to_owned(), json_value(&out.gaps)?);
    entry.insert("suspected".to_owned(), json_value(&out.suspected)?);
    // Written only when a pair was lost, so a log without one keeps its bytes (O106).
    if !out.sources_cut_off.is_empty() {
        entry.insert(
            "sources_cut_off".to_owned(),
            json_value(&out.sources_cut_off)?,
        );
    }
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
    let search_object = match entry.get("search_object") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            Some(Digest::from_hex(text).map_err(|_| corrupt("a search digest is not valid"))?)
        }
        Some(_) => return Err(corrupt("a search digest is not text")),
    };
    Ok(StageOut {
        written: records_from(entry.get("written"))?,
        held: records_from(entry.get("held"))?,
        rejected,
        counts,
        uncovered,
        unsearchable: unsearchable_from(&entry)?,
        search: list_from(&entry, "search")?,
        survivors: list_from(&entry, "survivors")?,
        search_object,
        gaps: list_from(&entry, "gaps")?,
        suspected: list_from(&entry, "suspected")?,
        sources_cut_off: list_from(&entry, "sources_cut_off")?,
    })
}

#[cfg(test)]
mod tests {
    use super::{stage_from_json, stage_to_json};
    use crate::build::state::{CutOffPair, StageOut};
    use hypertrial_contracts::RecordId;

    /// A stage log with no lost pair has no `sources_cut_off` key, so it keeps its bytes, and reads back with none (O106). A log
    /// from before O106 has no key either.
    #[test]
    fn a_stage_log_without_a_lost_pair_has_no_key_and_reads_back_with_none() {
        let value = stage_to_json("sources-disagree", &StageOut::default()).expect("the log");
        assert!(value.get("sources_cut_off").is_none());
        let bytes = serde_json::to_vec(&value).expect("the bytes");
        let read = stage_from_json(&bytes).expect("the stage");
        assert!(read.sources_cut_off.is_empty());
    }

    /// A lost pair, with its claims and files, is written to the stage log and read back as it was (O106).
    #[test]
    fn a_lost_pair_round_trips_through_the_stage_log() {
        let mut out = StageOut::default();
        out.sources_cut_off.push(CutOffPair {
            claims: vec![
                RecordId::new("clm-0001").expect("a claim"),
                RecordId::new("clm-0002").expect("a claim"),
            ],
            sources: vec!["README.md".to_owned(), "CHANGELOG.md".to_owned()],
        });
        let value = stage_to_json("sources-disagree", &out).expect("the log");
        assert_eq!(value["sources_cut_off"][0]["sources"][1], "CHANGELOG.md");
        let bytes = serde_json::to_vec(&value).expect("the bytes");
        let read = stage_from_json(&bytes).expect("the stage");
        assert_eq!(read.sources_cut_off, out.sources_cut_off);
    }
}
