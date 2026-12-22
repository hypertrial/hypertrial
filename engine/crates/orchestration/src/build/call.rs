//! Model calls. A call is answered from the index when the same request completed before. Otherwise its intent is
//! journaled, the port is called, and the reply is validated item by item. A reply with refused items gets one repair
//! retry, which names the refusals. A call that is not sent, refused or fails stops the stage: nothing of the stage is journaled as
//! complete, and a resumed build runs the stage again under new call identifiers.

use super::journal::{CallInfo, Reply, reply_from_payload, reply_payload, transfer};
use super::state::{Rejected, StageOut};
use super::{BuildError, Halt, Run, Step};
use crate::ports::{ModelCallError, ModelRequest, Part};
use crate::prompt::{Prompt, Repair};
use crate::store::{JournalEntry, TransferOutcome};
use hypertrial_contracts::{Cost, Digest, RecordId, Text};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// An item the stage keeps. Two items with the same key are one, so a repair that repeats an item adds nothing.
pub(crate) trait Keyed {
    /// The key that identifies the item within its stage.
    fn key(&self) -> String;
}

/// The items of a reply, each with a label such as `claims[2]` and whether it is accepted. An `Err` for the whole reply
/// means its shape is wrong, and no item of it is read.
pub(crate) type Checked<T> = Result<Vec<(String, Result<T, String>)>, String>;

/// A validator of a reply: the items it checks, with the call that answered.
pub(crate) type Validate<'v, T> = dyn Fn(&Value, &CallInfo) -> Checked<T> + 'v;

impl Run<'_> {
    /// The identifier of the next call of the run, `call-<run>-<n>`. Calls are numbered in the order they begin, so `n`
    /// is the number of intents the journal holds, plus one.
    pub(crate) fn next_call(&self) -> Step<RecordId> {
        let next = self.ledger()?.next;
        RecordId::new(&format!("call-{}-{next}", self.dir.id()))
            .map_err(|error| Halt::Failed(BuildError::Record(error.to_string())))
    }

    /// Makes one call, or replays it. A completed call is replayed from the index at no charge. Any other call is
    /// journaled before it is made. A call that does not reply stops the stage with [`Halt::Stop`].
    ///
    /// The request must carry the next call identifier, as [`Run::next_call`] gives it. A call that is not sent, because
    /// the port stops it before the send (a budget stop, or a call it reports as not sent), is journaled as `not_sent` with no
    /// charge.
    pub(crate) fn ask(&mut self, stage: &'static str, request: &ModelRequest) -> Step<Reply> {
        let key = request_key(request)?;
        if let Some((call, log)) = self.index.reply(&key) {
            let reply = reply_from_payload(&self.store.get_log(&log)?)?;
            if reply.info.call != call {
                return Err(Halt::Failed(BuildError::Journal(format!(
                    "request {key} is indexed under call {call} but its reply names {}",
                    reply.info.call
                ))));
            }
            // The reply is indexed before its transfer is written, so a run killed between the two has an intent with no
            // transfer. It is settled here, once, at the cost its reply recorded, and not at the worst case.
            if !self.settled(&call)? {
                self.settle(
                    &call,
                    stage,
                    reply.info.model.as_str(),
                    TransferOutcome::Replied,
                    reply.info.cost,
                )?;
            }
            self.replayed += 1;
            return Ok(reply);
        }
        let call = self.next_call()?;
        if request.call != call {
            return Err(Halt::Failed(BuildError::Invariant(format!(
                "the request names call {} but the next call is {call}",
                request.call
            ))));
        }
        let worst_case = match self.models.worst_case(request) {
            Ok(worst_case) => worst_case,
            Err(error) => {
                // Nothing is sent, so the intent carries no worst case and the call is closed with no charge.
                self.dir.append_journal(&JournalEntry::Intent {
                    call: call.clone(),
                    stage: text(stage)?,
                    worst_case: Cost::from_micro_dollars(0),
                })?;
                let reason = match error {
                    ModelCallError::BudgetStop { .. } => {
                        "the budget stopped a call before it was sent".to_owned()
                    }
                    // The port's fixed reason for the refusal, such as the gateway's, is carried into the stop.
                    ModelCallError::NotSent { reason, .. } => {
                        format!("a call was refused before it was sent: {reason}")
                    }
                    _ => "a call was refused before it was sent".to_owned(),
                };
                return self.not_sent(&call, stage, &reason);
            }
        };
        self.dir.append_journal(&JournalEntry::Intent {
            call: call.clone(),
            stage: text(stage)?,
            worst_case,
        })?;
        match self.models.call(request) {
            Ok(reply) => {
                if reply.call != call {
                    self.settle(
                        &call,
                        stage,
                        reply.model.as_str(),
                        TransferOutcome::Replied,
                        reply.cost,
                    )?;
                    return Err(Halt::Failed(BuildError::Invariant(format!(
                        "the model answered as {} for call {call}",
                        reply.call
                    ))));
                }
                let info = CallInfo {
                    call: call.clone(),
                    model: reply.model.clone(),
                    cost: reply.cost,
                    prompt_version: request.prompt_version.clone(),
                };
                let payload = serde_json_canonicalizer::to_vec(&reply_payload(&reply.value, &info))
                    .map_err(|error| BuildError::Invariant(error.to_string()))?;
                let log = self.store.put_log(&payload)?;
                self.index.append(
                    &self.dir,
                    &json!({
                        "kind": "reply",
                        "key": key,
                        "call": call.as_str(),
                        "log": log.to_string(),
                    }),
                )?;
                self.settle(
                    &call,
                    stage,
                    reply.model.as_str(),
                    TransferOutcome::Replied,
                    reply.cost,
                )?;
                Ok(Reply {
                    value: reply.value,
                    info,
                })
            }
            Err(ModelCallError::BudgetStop { .. }) => {
                self.not_sent(&call, stage, "the budget stopped a call before it was sent")
            }
            Err(ModelCallError::Refused {
                call: echoed,
                charged,
            }) => {
                self.settle(&call, stage, "unknown", TransferOutcome::Refused, charged)?;
                check_echo(&call, &echoed)?;
                Err(Halt::Stop {
                    stage,
                    reason: format!("call {call} was refused by the model"),
                })
            }
            Err(ModelCallError::Failed {
                call: echoed,
                charged,
                reason,
            }) => {
                self.settle(&call, stage, "unknown", TransferOutcome::Failed, charged)?;
                check_echo(&call, &echoed)?;
                Err(Halt::Stop {
                    stage,
                    reason: format!("call {call} failed: {reason}"),
                })
            }
            Err(ModelCallError::NotSent {
                call: echoed,
                reason,
            }) => {
                let stopped =
                    self.not_sent(&call, stage, &format!("call {call} was not sent: {reason}"));
                check_echo(&call, &echoed)?;
                stopped
            }
        }
    }

    /// Closes a call that was not sent: its transfer is `not_sent` with no charge, and the stage stops.
    fn not_sent(&self, call: &RecordId, stage: &'static str, reason: &str) -> Step<Reply> {
        self.settle(
            call,
            stage,
            "none",
            TransferOutcome::NotSent,
            Cost::from_micro_dollars(0),
        )?;
        Err(Halt::Stop {
            stage,
            reason: reason.to_owned(),
        })
    }

    /// Whether the journal holds a transfer for the call.
    fn settled(&self, call: &RecordId) -> Step<bool> {
        Ok(self.dir.journal_entries_tolerant()?.iter().any(
            |entry| matches!(entry, JournalEntry::Transfer { call: ended, .. } if ended == call),
        ))
    }

    /// Writes the transfer that ends a call.
    fn settle(
        &self,
        call: &RecordId,
        stage: &str,
        model: &str,
        outcome: TransferOutcome,
        charged: Cost,
    ) -> Step<()> {
        let entry = transfer(call, stage, model, outcome, charged)?;
        self.dir.append_journal(&entry)?;
        Ok(())
    }

    /// Runs a prompt through the model and returns the accepted items. Refused items are listed in `out`. When some were
    /// refused, the prompt is sent once more with the refusal reasons, and the items of both replies are kept. Items refused
    /// inside a well-formed reply are listed and the rest proceeds. A reply refused as a whole after the repair, or a call
    /// that does not reply, stops the stage.
    pub(crate) fn gather<T: Keyed>(
        &mut self,
        stage: &'static str,
        prompt: &Prompt,
        out: &mut StageOut,
        validate: &Validate<'_, T>,
    ) -> Step<Vec<T>> {
        let mut items: Vec<T> = Vec::new();
        let mut keys: BTreeSet<String> = BTreeSet::new();
        // The labels of the accepted items. A label that names a group (`check N`) is the same group in a repair, so a repair
        // refusal of a label an earlier reply accepted is not recorded (see `earlier` below).
        let mut accepted_labels: BTreeSet<String> = BTreeSet::new();
        // The refusals of the first reply, kept until the repair answers them, each with the reply it came from. A refusal the
        // repair neither accepts nor refuses is recorded from this list, so no first-reply refusal is lost.
        let mut deferred: Vec<(String, String, Value)> = Vec::new();
        let mut request = prompt.request(self.next_call()?)?;
        let mut sent: Vec<String> = Vec::new();
        for attempt in 0..2 {
            // The labels accepted by an earlier reply. A repair's refusal is dropped only for one of these, not for a label
            // the same repair accepts: the snapshot is taken before this attempt's items are read.
            let earlier = accepted_labels.clone();
            sent.push(request_key(&request)?);
            let reply = self.ask(stage, &request)?;
            let checked = match validate(&reply.value, &reply.info) {
                Ok(checked) => checked,
                // A reply refused as a whole, after the repair, is a failed call: the stage stops, as for a refused call.
                // Its replies are voided, so a resume asks the stage again under new call identifiers.
                Err(shape) if attempt == 1 => {
                    for key in &sent {
                        self.index.void(&self.dir, key)?;
                    }
                    return Err(Halt::Stop {
                        stage,
                        reason: format!("the repaired reply is still malformed: {shape}"),
                    });
                }
                Err(shape) => vec![("reply".to_owned(), Err(shape))],
            };
            // Whether the reply holds any item at all. A repair that yields none does not answer a deferred whole-reply refusal.
            let repair_yielded = !checked.is_empty();
            let mut refused: Vec<(String, String)> = Vec::new();
            let mut accepted_now: BTreeSet<String> = BTreeSet::new();
            for (item, result) in checked {
                match result {
                    Ok(value) => {
                        if keys.insert(value.key()) {
                            items.push(value);
                        }
                        accepted_now.insert(item.clone());
                        accepted_labels.insert(item);
                    }
                    Err(reason) => refused.push((item, reason)),
                }
            }
            // The claims repair (`Repair::RefusedClaims`) names each refused claim by its label. A label that names a claim is asked
            // once, however many items of the reply carry it, and the first of them gives the reason. A position label (`claims[i]`)
            // names no claim the model can identify, so its refusal is recorded now and is not sent for repair; with nothing left
            // to repair, no repair call is made.
            if attempt == 0 && prompt.repair == Repair::RefusedClaims {
                let mut seen = BTreeSet::new();
                refused.retain(|(item, _)| seen.insert(item.clone()));
                let (positional, fixable): (Vec<_>, Vec<_>) = std::mem::take(&mut refused)
                    .into_iter()
                    .partition(|(item, _)| item.starts_with("claims["));
                refused = fixable;
                for (item, reason) in positional {
                    let item = record_item(&item);
                    let record = self.refusal_record(stage, &item, &reason, &reply.value)?;
                    out.rejected.push(Rejected {
                        stage: stage.to_owned(),
                        item,
                        reason,
                        record: Some(record.to_string()),
                    });
                }
            }
            // A refusal is recorded only when the repair does not fix it. The refusals of the first reply wait for the repair
            // (`deferred`). At the repair, a deferred refusal is written unless the repair accepts or refuses its label: an
            // accepted label is fixed, and a refused one is written once, as the repair's own refusal. A reply-level refusal
            // (`reply`) is answered by a well-formed repair.
            if !refused.is_empty() && attempt == 0 {
                deferred = refused
                    .iter()
                    .map(|(item, reason)| (item.clone(), reason.clone(), reply.value.clone()))
                    .collect();
                request = prompt.repair_request(&refused, self.next_call()?)?;
                continue;
            }
            // The labels of the deferred refusals. A repair that refuses one of them again is recorded once, as the repair's
            // own refusal below, and the deferred copy is not written.
            let deferred_labels: BTreeSet<String> =
                deferred.iter().map(|(item, _, _)| item.clone()).collect();
            // Residual: a deferred refusal is matched to the repair by its label only. A first-reply `checks[i]` label names no
            // obligation, so a repair that answers that obligation as `check N` does not clear the refusal recorded under
            // `checks[i]`, which is written anyway.
            if attempt == 1 {
                let refused_now: BTreeSet<String> =
                    refused.iter().map(|(item, _)| item.clone()).collect();
                for (item, reason, value) in std::mem::take(&mut deferred) {
                    // A whole reply refused is answered by a repair that yields an item. A position label (`claims[i]`) names
                    // no claim, so a repair's item at that position does not answer it: only a label that names a claim does.
                    let answered = if item == "reply" {
                        repair_yielded
                    } else if item.starts_with("claims[") {
                        false
                    } else {
                        accepted_now.contains(&item) || refused_now.contains(&item)
                    };
                    if answered {
                        continue;
                    }
                    let item = record_item(&item);
                    let record = self.refusal_record(stage, &item, &reason, &value)?;
                    out.rejected.push(Rejected {
                        stage: stage.to_owned(),
                        item,
                        reason,
                        record: Some(record.to_string()),
                    });
                }
            }
            for (item, reason) in refused {
                // A repair that refuses an obligation or a claim the first reply accepted does not undo it, so the refusal is not
                // recorded. Only a label that names a group or a claim is compared: a position such as `claims[2]` may name another
                // item in the repair. A label the first reply also refused is not dropped here, since its deferred copy is
                // not written: this refusal is its one record.
                if attempt == 1
                    && (names_group(&item) || names_claim(&item))
                    && earlier.contains(&item)
                    && earlier.contains(&item)
                    && !deferred_labels.contains(&item)
                {
                    continue;
                }
                let item = record_item(&item);
                let record = self.refusal_record(stage, &item, &reason, &reply.value)?;
                out.rejected.push(Rejected {
                    stage: stage.to_owned(),
                    item,
                    reason,
                    record: Some(record.to_string()),
                });
            }
            break;
        }
        Ok(items)
    }

    /// Stores the record of one refused item under `rejected/`, and returns its digest. The record holds the stage, the item,
    /// the reason cut to `MAX_REASON_BYTES`, and the digest of the whole reply. It holds no request, no call key and no
    /// credential, and its bytes depend only on the reply, so a resumed refusal writes the same record.
    fn refusal_record(&self, stage: &str, item: &str, reason: &str, reply: &Value) -> Step<Digest> {
        let reply_bytes = serde_json_canonicalizer::to_vec(reply)
            .map_err(|error| BuildError::Invariant(error.to_string()))?;
        let bytes = serde_json_canonicalizer::to_vec(&json!({
            "format": REJECTED_FORMAT,
            "stage": stage,
            "item": item,
            "reason": bounded(reason, MAX_REASON_BYTES),
            "reply": Digest::of_bytes(&reply_bytes).to_string(),
        }))
        .map_err(|error| BuildError::Invariant(error.to_string()))?;
        Ok(self.store.put_rejected(&bytes)?)
    }
}

/// Whether an item label names a group of the checks stage (`check N`), which keeps its meaning across a repair. The record
/// identifiers of the checks stage (`obligation <id>`) are not group numbers.
fn names_group(label: &str) -> bool {
    label.starts_with("check ")
}

/// The longest item a rejected record carries, in bytes. A label holds the model's own text, so a longer one is cut and marked
/// with its length: the same label always gives the same item.
const MAX_ITEM_BYTES: usize = 512;

/// A label as a rejected record names it, at most `MAX_ITEM_BYTES` long.
fn record_item(label: &str) -> String {
    if label.len() <= MAX_ITEM_BYTES {
        return label.to_owned();
    }
    let marker = format!("...[{} bytes]", label.len());
    format!("{}{marker}", bounded(label, MAX_ITEM_BYTES - marker.len()))
}

/// Whether an item label names a claim: a claim's label is a JSON array of its subject, condition and guarantee.
fn names_claim(label: &str) -> bool {
    label.starts_with('[')
}

/// The format name of a rejected-output record.
const REJECTED_FORMAT: &str = "hypertrial-rejected/1";
/// The longest reason a rejected-output record holds, in bytes. A longer reason is cut at a character boundary.
const MAX_REASON_BYTES: usize = 512;

/// The longest prefix of `text` of at most `limit` bytes that ends at a character boundary.
fn bounded(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// A refused or failed call names the call it was made under. A different name is an engine fault.
fn check_echo(call: &RecordId, echoed: &RecordId) -> Step<()> {
    if echoed == call {
        return Ok(());
    }
    Err(Halt::Failed(BuildError::Invariant(format!(
        "the model reported call {echoed} for call {call}"
    ))))
}

fn text(value: &str) -> Step<Text> {
    Text::new(value).map_err(|error| Halt::Failed(BuildError::Record(error.to_string())))
}

/// The key of a request: its stage, prompt version, the digests of what it sends, and its schema. The same request
/// always has the same key, so a completed call is found again on resume. The call identifier is not part of it.
fn request_key(request: &ModelRequest) -> Step<String> {
    let parts: Vec<Value> = request.parts.iter().map(part_key).collect();
    let value = json!({
        "stage": request.stage.as_str(),
        "prompt_version": request.prompt_version.as_str(),
        "parts": parts,
        "schema": request.schema,
        "max_output_tokens": request.max_output_tokens,
    });
    let bytes = serde_json_canonicalizer::to_vec(&value)
        .map_err(|error| Halt::Failed(BuildError::Record(error.to_string())))?;
    Ok(Digest::of_bytes(&bytes).to_string())
}

fn part_key(part: &Part) -> Value {
    match part {
        Part::Instruction(text) => json!({"instruction": text}),
        Part::Included(included) => json!({
            "path": included.path().as_str(),
            "lines": match included.lines() {
                Some(range) => json!([range.start(), range.end()]),
                None => Value::Null,
            },
            "sha256": included.digest().to_string(),
        }),
        Part::Record { id, json } => json!({"record": id.as_str(), "json": json}),
    }
}
