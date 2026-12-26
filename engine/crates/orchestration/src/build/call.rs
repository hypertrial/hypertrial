//! Model calls. A call is answered from the index when the same request completed before. Otherwise its intent is
//! journaled, the port is called, and the reply is validated item by item. A reply with refused items gets one repair
//! retry, which names the refusals. A call that is not sent, refused or fails stops the stage: nothing of the stage is journaled as
//! complete, and a resumed build runs the stage again under new call identifiers. An answer cut off at the output limit
//! does not stop the stages that recover from it (O87): its request is indexed as cut off, and the stage takes the recovery path.

use super::journal::{CallInfo, Reply, reply_from_payload, reply_payload, transfer};
use super::state::{Rejected, StageOut};
use super::{BuildError, Halt, Run, Step};
use crate::ports::{ModelCallError, ModelRequest, Part};
use crate::prompt::{self, Prompt, Repair};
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

/// The request of one group of items, which gathers its items (O87).
pub(crate) type Ask<'a, I, T> = dyn Fn(&mut Run<'_>, &[I], &mut StageOut) -> Step<Gathered<T>> + 'a;

/// The outcome of one request: its reply, or its answer cut off at the output limit in a stage that recovers from it (O87).
pub(crate) enum Asked {
    Reply(Reply),
    /// The answer was cut off. Its request is indexed as cut off.
    Cut,
}

/// What a gather made of its requests.
pub(crate) enum Gathered<T> {
    /// The accepted items, of the first reply and of its repair.
    Items(Vec<T>),
    /// Nothing of the group is usable: its answer reached the output limit, or so did the repair of a reply refused as a
    /// whole (O87). The requests stay indexed as cut off; the caller splits the group or refuses its one item.
    Cut,
    /// The repair of a reply refused in its content was cut off, in a prompt whose repair is `Repair::Strict` (O106). Nothing
    /// of the group is kept, and the requests stay indexed as cut off. The caller decides what the lost item is.
    RepairCut,
    /// The repaired reply is malformed as a whole, in a run that makes such a reply final (`Run::malformed_is_final`). Names
    /// the refusal. No item of the group is kept, and no request is voided, so a resume refuses the same reply without a call.
    Malformed(String),
}

impl<T> Gathered<T> {
    /// The items of a stage that does not recover from a cut-off answer. Such a stage stops on one, so none reaches it.
    pub(crate) fn items(self, stage: &'static str) -> Step<Vec<T>> {
        match self {
            Self::Items(items) => Ok(items),
            Self::Cut | Self::RepairCut => Err(Halt::Failed(BuildError::Invariant(format!(
                "stage {stage} was cut off, and it does not recover from that"
            )))),
            Self::Malformed(reason) => Err(Halt::Malformed { stage, reason }),
        }
    }
}

/// The reason an item carries when its answer reached the output limit and nothing of it was kept (O87).
const CUT_REASON: &str = "the answer reached the output limit";

/// Whether a stage recovers from an answer cut off at the output limit (O87). Its answers are long, so it can be asked in
/// smaller groups or again. The other stages stop, as they do for any call that fails. `checks-change` recovers as `checks`
/// does. A cut-off `check-review` also writes a `truncated` line and does not stop the step, but it is never split: its group's
/// checks are dropped (O96). Sources Disagree is asked once more for a pair (O106), so it recovers too.
fn recovers(stage: &str) -> bool {
    matches!(
        stage,
        prompt::checks::STAGE
            | prompt::obligations::STAGE
            | prompt::claims_stated::STAGE
            | prompt::claims_inferred::STAGE
            | prompt::checks_change::STAGE
            | prompt::check_review::STAGE
            | prompt::sources_disagree::STAGE
    )
}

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
    /// charge. An answer cut off at the output limit is journaled as failed with its charge, and in a stage that recovers
    /// from it (O87) it is indexed as cut off and returned as [`Asked::Cut`]. A cut-off answer that is indexed is not asked
    /// again: a resume takes the same recovery path, and settles its transfer at the charge the index recorded.
    pub(crate) fn ask(&mut self, stage: &'static str, request: &ModelRequest) -> Step<Asked> {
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
            return Ok(Asked::Reply(reply));
        }
        if let Some((call, charged)) = self.index.cut(&key) {
            // A cut-off answer is indexed before its transfer, so a run killed between the two has an intent with no transfer.
            // It is settled here at the recorded charge, and the request is not asked again.
            if !recovers(stage) {
                return Err(Halt::Failed(BuildError::Journal(format!(
                    "request {key} is indexed as cut off, but stage {stage} does not recover from that"
                ))));
            }
            if !self.settled(&call)? {
                self.settle(&call, stage, "unknown", TransferOutcome::Failed, charged)?;
            }
            return Ok(Asked::Cut);
        }
        // A lost response may already have been billed. Do not send a new request until its
        // transfer has been reconciled. Indexed replies above can settle themselves safely.
        self.environment_ready()?;
        if let Some(call) = self.store.unsettled_call()? {
            return Err(Halt::Stop {
                stage,
                reason: format!(
                    "call {call} has an unresolved charge; reconcile it before sending another request"
                ),
            });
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
                Ok(Asked::Reply(Reply {
                    value: reply.value,
                    info,
                }))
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
            Err(ModelCallError::Truncated {
                call: echoed,
                charged,
            }) => {
                let recovering = recovers(stage);
                if recovering {
                    self.index.append(
                        &self.dir,
                        &json!({
                            "kind": "truncated",
                            "key": key,
                            "call": call.as_str(),
                            "charged": charged.to_string(),
                        }),
                    )?;
                }
                self.settle(&call, stage, "unknown", TransferOutcome::Failed, charged)?;
                check_echo(&call, &echoed)?;
                if recovering {
                    return Ok(Asked::Cut);
                }
                Err(Halt::Stop {
                    stage,
                    reason: format!("call {call} failed: {CUT_REASON}"),
                })
            }
            Err(ModelCallError::Uncertain { call: echoed, .. }) => {
                check_echo(&call, &echoed)?;
                // Do not settle an uncertain transfer: retaining the intent blocks future sends.
                Err(Halt::Stop {
                    stage,
                    reason: format!(
                        "call {call} has an unresolved charge; reconcile the transfer log before resuming"
                    ),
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
    fn not_sent<T>(&self, call: &RecordId, stage: &'static str, reason: &str) -> Step<T> {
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
    /// that does not reply, stops the stage. In a run that makes a reply refused as a whole final, a malformed repair is counted
    /// under `{stage}.repair_malformed` in `out`, and the first reply's accepted items are returned.
    pub(crate) fn gather<T: Keyed>(
        &mut self,
        stage: &'static str,
        prompt: &Prompt,
        out: &mut StageOut,
        validate: &Validate<'_, T>,
    ) -> Step<Gathered<T>> {
        self.gather_sent(stage, prompt, out, validate, &mut Vec::new())
    }

    /// [`Run::gather`], which also pushes the key of each request it sends onto `sent`, its repair included. Sources Disagree
    /// voids the keys of the pairs it loses when it stops at its limit (O106).
    pub(crate) fn gather_sent<T: Keyed>(
        &mut self,
        stage: &'static str,
        prompt: &Prompt,
        out: &mut StageOut,
        validate: &Validate<'_, T>,
        sent: &mut Vec<String>,
    ) -> Step<Gathered<T>> {
        let mut items: Vec<T> = Vec::new();
        let mut keys: BTreeSet<String> = BTreeSet::new();
        // The labels of the accepted items. A label that names a group (`check N`) is the same group in a repair, so a repair
        // refusal of a label an earlier reply accepted is not recorded (see `earlier` below).
        let mut accepted_labels: BTreeSet<String> = BTreeSet::new();
        // The refusals of the first reply, kept until the repair answers them, each with the reply it came from. A refusal the
        // repair neither accepts nor refuses is recorded from this list, so no first-reply refusal is lost.
        let mut deferred: Vec<(String, String, Value)> = Vec::new();
        let mut request = prompt.request(self.next_call()?)?;
        for attempt in 0..2 {
            // The labels accepted by an earlier reply. A repair's refusal is dropped only for one of these, not for a label
            // the same repair accepts: the snapshot is taken before this attempt's items are read.
            let earlier = accepted_labels.clone();
            sent.push(request_key(&request)?);
            let (answer, checked) = match self.ask(stage, &request)? {
                Asked::Reply(reply) => {
                    let checked = match validate(&reply.value, &reply.info) {
                        Ok(checked) => checked,
                        // A reply refused as a whole, after the repair, is a failed call: the stage stops, as for a refused
                        // call. Its replies are voided, so a resume asks the stage again under new call identifiers. In a run
                        // where it is final, the group gives `Gathered::Malformed` and nothing is voided.
                        Err(shape) if attempt == 1 => {
                            if !self.malformed_is_final {
                                for key in sent.iter() {
                                    self.index.void(&self.dir, key)?;
                                }
                                return Err(Halt::Stop {
                                    stage,
                                    reason: format!(
                                        "the repaired reply is still malformed: {shape}"
                                    ),
                                });
                            }
                            // The first reply was malformed too: nothing of the group was accepted, so the group is malformed.
                            if deferred.iter().any(|(item, _, _)| item == "reply") {
                                return Ok(Gathered::Malformed(shape));
                            }
                            // Only the repair is malformed. The first reply's accepted items are kept, and its refusals are
                            // listed with their first reasons, as after a repair that is cut off. The count tells the caller
                            // that the repair was malformed, so the step can name the stage. A build never reaches it.
                            out.count(&format!("{stage}.repair_malformed"), 1);
                            Vec::new()
                        }
                        Err(shape) => vec![("reply".to_owned(), Err(shape))],
                    };
                    (reply.value, checked)
                }
                Asked::Cut => {
                    // The first request has no reply to repair, so the group is cut. So is the repair of a reply refused as a
                    // whole: nothing was accepted, and that reply's refusal is not recorded (O87). Otherwise a repair that is
                    // cut off yields nothing, and the first reply's refusals are recorded below with their first reasons. A
                    // `Strict` repair that is cut off loses the group at once, so its caller can say which item is lost (O106).
                    if attempt == 0 {
                        return Ok(Gathered::Cut);
                    }
                    if prompt.repair == Repair::Strict {
                        return Ok(Gathered::RepairCut);
                    }
                    if deferred.iter().any(|(item, _, _)| item == "reply") {
                        return Ok(Gathered::Cut);
                    }
                    (Value::Null, Vec::new())
                }
            };
            // Whether the reply holds any item at all. A repair that yields none does not answer a deferred whole-reply refusal.
            let repair_yielded = !checked.is_empty();
            let mut refused: Vec<(String, String)> = Vec::new();
            let mut accepted_now: BTreeSet<String> = BTreeSet::new();
            for (item, result) in checked {
                match result {
                    Ok(value) => {
                        // With `Repair::RefusalWins` every accepted item is kept, so that its caller sees a later item that
                        // disagrees with an earlier one and settles them (see `check_review::settle`).
                        let fresh = keys.insert(value.key());
                        if fresh || prompt.repair == Repair::RefusalWins {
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
                    let record = self.refusal_record(stage, &item, &reason, &answer)?;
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
                    .map(|(item, reason)| (item.clone(), reason.clone(), answer.clone()))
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
                    && !deferred_labels.contains(&item)
                {
                    continue;
                }
                let item = record_item(&item);
                let record = self.refusal_record(stage, &item, &reason, &answer)?;
                out.rejected.push(Rejected {
                    stage: stage.to_owned(),
                    item,
                    reason,
                    record: Some(record.to_string()),
                });
            }
            break;
        }
        Ok(Gathered::Items(items))
    }

    /// Voids the reply or the cut-off answer of each request, so that a resume asks it again under new call identifiers (O106).
    pub(crate) fn void_keys(&mut self, keys: &[String]) -> Step<()> {
        for key in keys {
            self.index.void(&self.dir, key)?;
        }
        Ok(())
    }

    /// Stores the record of one refused item under `rejected/`, and returns its digest. The record holds the stage, the item,
    /// the reason cut to `MAX_REASON_BYTES`, and the digest of the whole reply. It holds no request, no call key and no
    /// credential, and its bytes depend only on the reply, so a resumed refusal writes the same record.
    fn refusal_record(&self, stage: &str, item: &str, reason: &str, reply: &Value) -> Step<Digest> {
        let reply_bytes = serde_json_canonicalizer::to_vec(reply)
            .map_err(|error| BuildError::Invariant(error.to_string()))?;
        self.put_refusal(
            stage,
            item,
            reason,
            json!(Digest::of_bytes(&reply_bytes).to_string()),
        )
    }

    /// Stores the record of one refused item under `rejected/`. `reply` is the digest of the reply the refusal came from, or
    /// null when the engine kept no reply, as for an item whose answer was cut off (O87).
    fn put_refusal(&self, stage: &str, item: &str, reason: &str, reply: Value) -> Step<Digest> {
        let bytes = serde_json_canonicalizer::to_vec(&json!({
            "format": REJECTED_FORMAT,
            "stage": stage,
            "item": item,
            "reason": bounded(reason, MAX_REASON_BYTES),
            "reply": reply,
        }))
        .map_err(|error| BuildError::Invariant(error.to_string()))?;
        Ok(self.store.put_rejected(&bytes)?)
    }
}

/// Asks one group of a stage that recovers from a cut-off answer (O87). `ask` makes the group's request and gathers its items.
/// A cut-off answer splits the group into two halves, the first the larger, and each half is asked as a group of its own, so
/// that it is numbered and repaired on its own. A group of one item is refused, named by `label`, and gives no items, so the
/// stage goes on. It is only for a stage whose items do not refer to each other by their number in the request: a half is
/// numbered from 1 again, so `check-review` never uses it, and its reviews are gathered by `gather` alone.
pub(crate) fn ask_group<I, T>(
    run: &mut Run<'_>,
    stage: &'static str,
    out: &mut StageOut,
    group: &[I],
    label: &dyn Fn(&I) -> String,
    ask: &Ask<'_, I, T>,
) -> Step<Vec<T>> {
    // A review is never split: its halves would settle different checks under one number, so a cut-off review is dropped
    // by its group, not asked in halves (O87). Nothing is asked here for it.
    if stage == prompt::check_review::STAGE {
        return Err(Halt::Failed(BuildError::Invariant(format!(
            "stage {stage} is asked as a group that is split, and a review is never split (O87)"
        ))));
    }
    match ask(run, group, out)? {
        Gathered::Items(items) => Ok(items),
        Gathered::Malformed(reason) => Err(Halt::Malformed { stage, reason }),
        // Only Sources Disagree's prompts are `Repair::Strict`, and it never comes through here.
        Gathered::RepairCut => Err(Halt::Failed(BuildError::Invariant(format!(
            "stage {stage} lost a repair to a cut-off answer, and a group that is split takes none"
        )))),
        Gathered::Cut => {
            if let [only] = group {
                refuse_cut(run, stage, out, label(only))?;
                return Ok(Vec::new());
            }
            let (first, second) = group.split_at(group.len().div_ceil(2));
            let mut items = ask_group(run, stage, out, first, label, ask)?;
            items.extend(ask_group(run, stage, out, second, label, ask)?);
            Ok(items)
        }
    }
}

/// Refuses one item whose answer was cut off down to it. The engine kept no reply, so the record holds a null reply and its
/// bytes are the same on a resume (O87).
fn refuse_cut(run: &Run<'_>, stage: &'static str, out: &mut StageOut, item: String) -> Step<()> {
    let record = run.put_refusal(stage, &item, CUT_REASON, Value::Null)?;
    out.rejected.push(Rejected {
        stage: stage.to_owned(),
        item,
        reason: CUT_REASON.to_owned(),
        record: Some(record.to_string()),
    });
    Ok(())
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

#[cfg(test)]
pub(crate) mod tests {
    use super::{BuildError, Checked, Gathered, Halt, Keyed, ask_group, recovers, request_key};
    use crate::build::journal::{CallInfo, Index};
    use crate::build::state::StageOut;
    use crate::build::{Run, Search};
    use crate::fake::{CounterNonce, FakeModel, FakeStubs};
    use crate::ports::{
        CheckRunner, IdKind, ModelCallError, ModelCalls, ModelReply, ModelRequest, NonceSource,
        Part,
    };
    use crate::prompt::check_review;
    use crate::prompt::checks_change;
    use crate::prompt::{Prompt, Repair};
    use crate::store::{JournalEntry, Store};
    use hypertrial_contracts::{Cost, RecordId, Revision, Text};
    use serde_json::{Value, json};
    use tempfile::TempDir;

    #[derive(Debug)]
    struct Item(String);

    impl Keyed for Item {
        fn key(&self) -> String {
            self.0.clone()
        }
    }

    /// Accepts a reply that names its item in `ok`. Any other reply is malformed as a whole.
    fn validate(value: &Value, _info: &CallInfo) -> Checked<Item> {
        let name = value
            .get("ok")
            .and_then(Value::as_str)
            .ok_or_else(|| "the reply has no ok text".to_owned())?;
        Ok(vec![(name.to_owned(), Ok(Item(name.to_owned())))])
    }

    fn prompt() -> Prompt {
        Prompt {
            stage: "test-stage",
            prompt_version: "test-stage/1",
            instruction: "Reply with the ok text.".to_owned(),
            parts: Vec::new(),
            schema: json!({"type": "object"}),
            repair: Repair::Complete,
        }
    }

    /// A reply that the validator refuses as a whole.
    fn malformed_reply() -> Result<ModelReply, ModelCallError> {
        reply(json!({"bad": true}))
    }

    /// A reply with the given value.
    pub(crate) fn reply(value: Value) -> Result<ModelReply, ModelCallError> {
        Ok(ModelReply {
            value,
            call: RecordId::new("call-echoed").expect("a call"),
            model: Text::new("a-model").expect("a model"),
            cost: Cost::from_micro_dollars(1_000),
        })
    }

    pub(crate) fn store() -> (TempDir, Store) {
        let dir = TempDir::new().expect("a temporary directory");
        let store = Store::create(&dir.path().join("state"), "test-target").expect("the store");
        (dir, store)
    }

    /// The key of the first request of the prompt. The key does not depend on the call identifier.
    fn first_key() -> String {
        let call = RecordId::new("call-run-0001-1").expect("a call");
        request_key(&prompt().request(call).expect("a request")).expect("a key")
    }

    /// A run over `run`'s directory, read as a build or a resume reads it.
    pub(crate) fn open<'a>(
        store: &'a Store,
        run: &RecordId,
        models: &'a dyn ModelCalls,
        checks: &'a dyn CheckRunner,
        nonces: &'a dyn NonceSource,
        malformed_is_final: bool,
    ) -> Run<'a> {
        let dir = store.run_dir(run).expect("the run directory");
        let mut index = Index::open(&dir).expect("the index");
        if index.build().is_none() {
            index
                .append(
                    &dir,
                    &json!({"kind":"run", "run":run.as_str(), "build":"test", "search":"off"}),
                )
                .expect("run entry");
        }
        Run {
            store,
            models,
            checks,
            nonces,
            revision: Revision::new(&"a".repeat(40)).expect("a revision"),
            dir,
            index,
            replayed: 0,
            search: Search::Off,
            mismatch: None,
            malformed_is_final,
        }
    }

    #[test]
    fn an_unsettled_call_holds_new_requests_until_reconciled() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script("test-stage", reply(json!({"ok": "yes"})));
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("run");
        let mut build = open(&store, &run, &model, &checks, &nonces, false);
        let old_call = RecordId::new("call-run-0001-1").expect("call");
        build
            .dir
            .append_journal(&JournalEntry::Intent {
                call: old_call,
                stage: Text::new("test-stage").expect("stage"),
                worst_case: Cost::from_micro_dollars(2000),
            })
            .expect("intent");
        let request = prompt()
            .request(build.next_call().expect("next call"))
            .expect("request");
        let result = build.ask("test-stage", &request);
        assert!(
            matches!(result, Err(Halt::Stop { ref reason, .. }) if reason.contains("unresolved charge"))
        );
        assert!(model.requests().is_empty());
    }

    #[test]
    fn a_transfer_log_failure_keeps_the_intent_and_refuses_a_second_send() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.set_worst_case(Cost::from_micro_dollars(2_000));
        model.script(
            "test-stage",
            Err(ModelCallError::Uncertain {
                call: RecordId::new("placeholder").expect("id"),
                reported_cost: Cost::from_micro_dollars(3_000),
            }),
        );
        model.script("test-stage", reply(json!({"ok": "later"})));
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("run");
        let mut build = open(&store, &run, &model, &checks, &nonces, false);
        let first = prompt()
            .request(build.next_call().expect("next call"))
            .expect("request");
        assert!(matches!(
            build.ask("test-stage", &first),
            Err(Halt::Stop { .. })
        ));
        assert_eq!(build.dir.journal_entries().expect("journal").len(), 1);
        let second = prompt()
            .request(build.next_call().expect("next call"))
            .expect("request");
        assert!(
            matches!(build.ask("test-stage", &second), Err(Halt::Stop { ref reason, .. }) if reason.contains("unresolved charge"))
        );
        assert_eq!(model.requests().len(), 1);
        assert_eq!(build.dir.journal_entries().expect("journal").len(), 1);
    }

    #[test]
    fn a_build_stops_on_a_reply_still_malformed_after_its_repair_and_voids_its_requests() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script("test-stage", malformed_reply());
        model.script("test-stage", malformed_reply());
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, false);
        let stopped = build.gather("test-stage", &prompt(), &mut StageOut::default(), &validate);
        let Err(Halt::Stop { reason, .. }) = stopped else {
            panic!("a build stops on a malformed reply");
        };
        assert!(reason.contains("still malformed"), "{reason}");
        assert!(
            build.index.reply(&first_key()).is_none(),
            "the requests are voided, so a resume asks them again"
        );
    }

    #[test]
    fn a_step_takes_a_reply_still_malformed_after_its_repair_as_final_and_a_replay_makes_no_call() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script("test-stage", malformed_reply());
        model.script("test-stage", malformed_reply());
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut step = open(&store, &run, &model, &checks, &nonces, true);
        let answer = step
            .gather("test-stage", &prompt(), &mut StageOut::default(), &validate)
            .expect("the gather of the step");
        let Gathered::Malformed(reason) = answer else {
            panic!("the reply is final in the step");
        };
        assert!(reason.contains("the reply has no ok text"), "{reason}");
        assert!(
            step.index.reply(&first_key()).is_some(),
            "the reply stays in the index"
        );
        let calls = model.requests().len();
        assert_eq!(calls, 2, "the first request and its repair");

        // A resume reads the same index, and the model has no reply left to give, so any call would fail the gather.
        let mut resumed = open(&store, &run, &model, &checks, &nonces, true);
        let answer = resumed
            .gather("test-stage", &prompt(), &mut StageOut::default(), &validate)
            .expect("the replayed gather");
        let Gathered::Malformed(again) = answer else {
            panic!("the replayed reply is final too");
        };
        assert_eq!(again, reason);
        assert_eq!(model.requests().len(), calls, "the replay makes no call");
    }

    /// One review of a check, as the review reply holds it.
    fn review(check: i64, tests: bool, only: bool, reason: &str) -> Value {
        json!({"check": check, "tests_obligation": tests, "only_required": only, "reason": reason})
    }

    /// A prompt of the review stage, whose instruction the tests do not read.
    fn review_prompt() -> Prompt {
        review_prompt_with(Repair::RefusalWins)
    }

    /// The review prompt with the given repair, so a test can compare the review policy with the build's.
    fn review_prompt_with(repair: Repair) -> Prompt {
        Prompt {
            stage: check_review::STAGE,
            prompt_version: check_review::PROMPT_VERSION,
            instruction: "Review the traces.".to_owned(),
            parts: Vec::new(),
            schema: check_review::schema(),
            repair,
        }
    }

    /// The instruction parts of a request, joined: a repair names each refused item in one of them.
    fn instructions(request: &ModelRequest) -> String {
        request
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Instruction(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// A review that skips a trace is refused by its label, and the repair names it and is accepted (O96).
    #[test]
    fn a_review_that_skips_a_check_is_repaired() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script(
            check_review::STAGE,
            reply(json!({"reviews": [review(1, true, true, "")]})),
        );
        model.script(
            check_review::STAGE,
            reply(json!({"reviews": [review(1, true, true, ""), review(2, true, true, "")]})),
        );
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, false);
        let answer = build.gather(
            check_review::STAGE,
            &review_prompt(),
            &mut StageOut::default(),
            &|value, _| check_review::read_reviews(value, 2),
        );
        let Ok(Gathered::Items(items)) = answer else {
            panic!("the repaired review is accepted");
        };
        let (kept, _) = check_review::settle(&items);
        let keys: Vec<String> = kept
            .iter()
            .map(|review| format!("check {}", review.check))
            .collect();
        assert_eq!(keys, ["check 1", "check 2"]);
        let requests = model.requests();
        assert_eq!(requests.len(), 2, "the review and its repair");
        assert!(instructions(&requests[1]).contains("- check 2: no review for check 2"));
    }

    /// The stages that review and change the checks recover from a cut-off answer, as the build's checks do (O87).
    #[test]
    fn the_change_and_review_stages_recover_from_a_cut_off_answer() {
        assert!(recovers(checks_change::STAGE));
        assert!(recovers(check_review::STAGE));
    }

    /// Sources Disagree recovers from a cut-off answer, since it is asked once more for a pair (O106).
    #[test]
    fn sources_disagree_recovers_from_a_cut_off_answer() {
        assert!(recovers(crate::prompt::sources_disagree::STAGE));
    }

    /// A prompt of Sources Disagree, whose repair is `Repair::Strict`. The stage recovers from a cut-off answer, as it must for
    /// the cut-off cases to be cut and not a stop.
    fn strict_prompt() -> Prompt {
        Prompt {
            stage: crate::prompt::sources_disagree::STAGE,
            prompt_version: crate::prompt::sources_disagree::PROMPT_VERSION,
            repair: Repair::Strict,
            ..prompt()
        }
    }

    /// A validator that refuses its one item, so that the reply is repaired.
    fn refuse_item(_value: &Value, _info: &CallInfo) -> Checked<Item> {
        Ok(vec![("pair".to_owned(), Err("refused".to_owned()))])
    }

    /// A repair cut off under `Repair::Strict` gives `Gathered::RepairCut`: nothing of the group is kept, and the first reply's
    /// refusal is not recorded, since the caller loses the pair and says so (O106).
    #[test]
    fn a_repair_cut_off_under_a_strict_prompt_gives_repair_cut_and_records_no_refusal() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script(
            crate::prompt::sources_disagree::STAGE,
            reply(json!({"ok": "first"})),
        );
        model.script(
            crate::prompt::sources_disagree::STAGE,
            Err(ModelCallError::Truncated {
                call: RecordId::new("call-cut").expect("a call"),
                charged: Cost::from_micro_dollars(1_000),
            }),
        );
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, false);
        let mut out = StageOut::default();
        let answer = build.gather(
            crate::prompt::sources_disagree::STAGE,
            &strict_prompt(),
            &mut out,
            &refuse_item,
        );
        let Ok(Gathered::<Item>::RepairCut) = answer else {
            panic!("a cut-off repair under a strict prompt is a repair cut");
        };
        assert_eq!(model.requests().len(), 2, "the reply and its repair");
        assert!(out.rejected.is_empty(), "{:?}", out.rejected);
    }

    /// The same repair under the complete prompt of a stage that recovers keeps the first reply's refusal, as O87 says.
    #[test]
    fn a_repair_cut_off_under_a_complete_prompt_is_not_a_repair_cut() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script(crate::prompt::checks::STAGE, reply(json!({"ok": "first"})));
        model.script(
            crate::prompt::checks::STAGE,
            Err(ModelCallError::Truncated {
                call: RecordId::new("call-cut").expect("a call"),
                charged: Cost::from_micro_dollars(1_000),
            }),
        );
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, false);
        let mut out = StageOut::default();
        let complete = Prompt {
            stage: crate::prompt::checks::STAGE,
            prompt_version: crate::prompt::checks::PROMPT_VERSION,
            ..prompt()
        };
        let answer = build.gather(
            crate::prompt::checks::STAGE,
            &complete,
            &mut out,
            &refuse_item,
        );
        assert!(
            matches!(answer, Ok(Gathered::Items(ref items)) if items.is_empty()),
            "the first reply's accepted items are kept, which are none"
        );
        assert_eq!(
            out.rejected.len(),
            1,
            "the first reply's refusal is recorded"
        );
    }

    /// A first request cut off under `Repair::Strict` is still `Gathered::Cut`, so the caller asks once more (O106).
    #[test]
    fn a_first_request_cut_off_under_a_strict_prompt_is_a_cut_not_a_repair_cut() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script(
            crate::prompt::sources_disagree::STAGE,
            Err(ModelCallError::Truncated {
                call: RecordId::new("call-cut").expect("a call"),
                charged: Cost::from_micro_dollars(1_000),
            }),
        );
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, false);
        let answer = build.gather(
            crate::prompt::sources_disagree::STAGE,
            &strict_prompt(),
            &mut StageOut::default(),
            &validate,
        );
        let Ok(Gathered::<Item>::Cut) = answer else {
            panic!("a cut-off first request is a cut");
        };
        assert_eq!(model.requests().len(), 1, "no repair is asked");
    }

    /// A cut-off answer of `check-review` is not split: the gather makes one request, writes one `truncated` line, and gives
    /// `Gathered::Cut` for it, so the caller drops the group's checks (O87, O96).
    #[test]
    fn a_cut_off_check_review_is_one_truncated_request_and_gives_a_cut() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script(
            check_review::STAGE,
            Err(ModelCallError::Truncated {
                call: RecordId::new("call-cut").expect("a call"),
                charged: Cost::from_micro_dollars(1_000),
            }),
        );
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, false);
        let answer = build.gather(
            check_review::STAGE,
            &review_prompt(),
            &mut StageOut::default(),
            &|value, _| check_review::read_reviews(value, 2),
        );
        let Ok(Gathered::Cut) = answer else {
            panic!("the cut-off group gives a cut");
        };
        assert_eq!(
            model.requests().len(),
            1,
            "the cut-off request is not split"
        );
        let lines = store
            .run_dir(&run)
            .expect("the run")
            .index_lines()
            .expect("the index");
        let truncated = lines
            .iter()
            .filter(|line| line.contains("\"kind\":\"truncated\""))
            .count();
        assert_eq!(truncated, 1, "one truncated line is written");
    }

    /// A false answer with no reason is a review, which refuses its check, and no repair is asked for (O96).
    #[test]
    fn a_false_answer_without_a_reason_is_a_review_and_needs_no_repair() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script(
            check_review::STAGE,
            reply(json!({"reviews": [review(1, false, true, ""), review(2, true, true, "")]})),
        );
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, false);
        let answer = build.gather(
            check_review::STAGE,
            &review_prompt(),
            &mut StageOut::default(),
            &|value, _| check_review::read_reviews(value, 2),
        );
        let Ok(Gathered::Items(items)) = answer else {
            panic!("the review is accepted");
        };
        assert_eq!(items.len(), 2, "the false answer is an accepted review");
        assert_eq!(model.requests().len(), 1, "a false answer is not repaired");
        let (kept, refused) = check_review::settle(&items);
        assert_eq!(
            kept.iter().map(|review| review.check).collect::<Vec<_>>(),
            [2]
        );
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].check, 1);
        assert_eq!(refused[0].reason, "no reason given");
    }

    /// The items of a review gathered with the given repair, in a store of its own. The first reply approves check 1 and gives
    /// no review for check 2, so it is repaired; the repair refuses check 1 with a reason and approves check 2.
    fn gathered_reviews(repair: Repair) -> Vec<check_review::Review> {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script(
            check_review::STAGE,
            reply(json!({"reviews": [review(1, true, true, "")]})),
        );
        model.script(
            check_review::STAGE,
            reply(json!({"reviews": [review(1, false, true, "the trace never sets up the queue"), review(2, true, true, "")]})),
        );
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, false);
        let answer = build.gather(
            check_review::STAGE,
            &review_prompt_with(repair),
            &mut StageOut::default(),
            &|value, _| check_review::read_reviews(value, 2),
        );
        let Ok(Gathered::Items(items)) = answer else {
            panic!("the repaired reviews are accepted");
        };
        items
    }

    /// A repair that refuses a check the first reply approved: the gather keeps both reviews, and `check_review::settle` drops
    /// the check, so the refusal stands. With the build's policy the first reply's approval is kept, as before.
    #[test]
    fn a_refusal_in_the_repair_is_settled_against_the_approval_of_the_first_reply() {
        let items = gathered_reviews(Repair::RefusalWins);
        assert_eq!(items.len(), 3, "both replies' accepted reviews are kept");
        let (reviews, _) = check_review::settle(&items);
        let kept: Vec<usize> = reviews.iter().map(|review| review.check).collect();
        assert_eq!(
            kept,
            [2],
            "check 1 has a refusal in the repair, so it is dropped"
        );

        let build_items = gathered_reviews(Repair::Complete);
        let approved = build_items
            .iter()
            .filter(|review| review.check == 1 && review.tests_obligation)
            .count();
        assert_eq!(
            approved, 1,
            "the build's rule keeps the first reply's approval"
        );
        assert_eq!(
            build_items.len(),
            2,
            "the build's rule keeps one item for each check"
        );
    }

    /// A malformed repair of a well-formed reply keeps what the reply accepted, and lists its refusals with their first reasons.
    /// The first reply has a check that is missing, and the repair is malformed as a whole.
    #[test]
    fn a_malformed_repair_keeps_what_the_first_reply_accepted_and_lists_its_refusals() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script(
            check_review::STAGE,
            reply(json!({"reviews": [review(1, true, true, "")]})),
        );
        model.script(check_review::STAGE, malformed_reply());
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, true);
        let mut out = StageOut::default();
        let answer = build.gather(
            check_review::STAGE,
            &review_prompt(),
            &mut out,
            &|value, _| check_review::read_reviews(value, 2),
        );
        let Ok(Gathered::Items(items)) = answer else {
            panic!("the first reply's accepted review is kept");
        };
        let keys: Vec<String> = items.iter().map(Keyed::key).collect();
        assert_eq!(keys, ["check 1"]);
        assert_eq!(
            out.counts.get("check-review.repair_malformed"),
            Some(&1),
            "the caller is told that the repair was malformed"
        );
        assert!(
            out.rejected
                .iter()
                .any(|entry| entry.reason == "no review for check 2"),
            "check 2's refusal is listed with its first reason"
        );
        assert_eq!(model.requests().len(), 2, "the review and its repair");
    }

    /// A reply malformed in the first request and in the repair is a `Halt::Malformed` of its stage, so the step can tell it
    /// apart from a failure. A build's `items` does not give it.
    #[test]
    fn a_final_malformed_reply_is_a_halt_that_names_its_stage() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script("test-stage", malformed_reply());
        model.script("test-stage", malformed_reply());
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, true);
        let gathered = build
            .gather("test-stage", &prompt(), &mut StageOut::default(), &validate)
            .expect("the gather");
        let Err(Halt::Malformed { stage, reason }) = gathered.items("test-stage") else {
            panic!("the malformed reply is a halt of its stage");
        };
        assert_eq!(stage, "test-stage");
        assert!(reason.contains("the reply has no ok text"), "{reason}");
    }

    /// A review is never asked as a group that is split: `ask_group` gives an invariant error before any request, so a
    /// cut-off review cannot be split into halves that settle different checks under one number (O87).
    #[test]
    fn a_review_is_not_asked_as_a_split_group() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, true);
        let asked = std::cell::Cell::new(0);
        let answer = ask_group(
            &mut build,
            check_review::STAGE,
            &mut StageOut::default(),
            &[1_u32, 2],
            &|item: &u32| item.to_string(),
            &|_run: &mut Run<'_>, _group: &[u32], _out: &mut StageOut| {
                asked.set(asked.get() + 1);
                Ok(Gathered::<u32>::Cut)
            },
        );
        assert!(
            matches!(answer, Err(Halt::Failed(BuildError::Invariant(_)))),
            "a review that is split is an invariant error"
        );
        assert_eq!(asked.get(), 0, "no request is asked for a split review");
        assert!(model.requests().is_empty());
    }

    /// A group whose reply is malformed gives the same halt through `ask_group`, so the checks-change step can drop the group.
    /// In a build, the same reply stops the stage.
    #[test]
    fn a_group_with_a_final_malformed_reply_is_a_halt_that_names_its_stage() {
        let (_dir, store) = store();
        let model = FakeModel::new();
        model.script("test-stage", malformed_reply());
        model.script("test-stage", malformed_reply());
        let (checks, nonces) = (FakeStubs::new(), CounterNonce::default());
        let run = store.allocate_id(IdKind::Run).expect("a run");
        let mut build = open(&store, &run, &model, &checks, &nonces, true);
        let answer = ask_group(
            &mut build,
            "test-stage",
            &mut StageOut::default(),
            &[1_u32],
            &|item: &u32| item.to_string(),
            &|run: &mut Run<'_>, _group: &[u32], out: &mut StageOut| {
                run.gather("test-stage", &prompt(), out, &validate)
            },
        );
        let Err(Halt::Malformed { stage, .. }) = answer else {
            panic!("the group gives a halt of its stage");
        };
        assert_eq!(stage, "test-stage");
    }
}
