//! Stage S5: execute. No model is called. Each held check runs through the [`CheckRunner`] port at revision 1, and is written
//! only when its outcome is sound: the failing control failed, the witness reached the case, the log is the one the result
//! names, and the result matches the inputs it was run with.
//!
//! The decision for a failing body is in one function, [`decide`], because the design leaves it open. A failing body on an
//! inferred claim is refused and listed. On a stated claim it is kept and listed as an input to Sources Disagree.
//!
//! Each check is recorded in the run's index when it completes, with what it added to the build (its records, its refusal
//! and its Sources Disagree input) as a log. A resumed build restores those outcomes without running the checks again. A
//! check that began and did not complete keeps the result identifier and nonce it began with, so the resumed run is the one
//! an uninterrupted build would have made.

use super::inventory::Inventory;
use super::journal::{stage_from_json, stage_to_json};
use super::state::{DisagreeInput, Rejected, StageOut, State};
use super::{BuildError, Halt, Run, Step};
use crate::ports::{CheckInputs, CheckOutcome, IdKind, OutcomeMismatch};
use hypertrial_contracts::{
    Basis, Check, CheckRef, Cites, Claim, Evidences, Method, Provenance, Record, RecordId,
    ResultRef, RunOutcome, Source,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The name a rejected check carries in the rejected list.
const STAGE: &str = "checks-run";

/// What one check adds to the build: the stage output it contributes, and a Sources Disagree input when it has one.
struct Delta {
    out: StageOut,
    disagree: Option<DisagreeInput>,
}

/// Runs every held check, in identifier order, and writes the accepted ones. A check the index already holds is restored
/// from its log instead of run.
pub(crate) fn run(run: &mut Run<'_>, inventory: &Inventory, state: &mut State) -> Step<()> {
    let held = std::mem::take(&mut state.held);
    let mut checks: Vec<Check> = Vec::new();
    let mut discharges: BTreeMap<RecordId, Record> = BTreeMap::new();
    for record in held {
        match record {
            Record::Check(check) => checks.push(check),
            Record::Discharges(edge) => {
                discharges.insert(edge.from.id().clone(), Record::Discharges(edge));
            }
            _ => {}
        }
    }
    checks.sort_by(|a, b| a.common.id.cmp(&b.common.id));
    for check in checks {
        let check_id = check.common.id.clone();
        let key = check_id.to_string();
        if let Some(log) = run.index.check(&key) {
            let delta = delta_from(&run.store.get_log(&log)?)?;
            restore(run, state, delta)?;
            continue;
        }
        let Some(discharge @ Record::Discharges(edge)) = discharges.get(&check_id) else {
            return Err(Halt::Failed(BuildError::Invariant(format!(
                "check {check_id} has no discharge"
            ))));
        };
        let obligation = edge.to.id().clone();
        let Some(claim) = claim_of(state, &obligation) else {
            return Err(Halt::Failed(BuildError::Invariant(format!(
                "obligation {obligation} has no claim"
            ))));
        };
        let inputs = begin(run, inventory, &key)?;
        let delta = match run.checks.run_check(&inventory.snapshot, &check, &inputs) {
            Ok(outcome) => judge(
                run,
                state,
                Judged {
                    check: &check,
                    discharge,
                    obligation: &obligation,
                    claim: &claim,
                    inputs: &inputs,
                    outcome,
                },
            )?,
            Err(error) => refused(&check_id, "checks.errored", error.reason),
        };
        apply(run, state, &key, delta)?;
    }
    Ok(())
}

/// The inputs of a check's run. A check that began and did not complete keeps the identifiers it began with. Otherwise
/// they are new, and they are recorded in the index before the run starts.
fn begin(run: &mut Run<'_>, inventory: &Inventory, key: &str) -> Step<CheckInputs> {
    if let Some((result_id, nonce)) = run.index.begun(key) {
        return Ok(CheckInputs {
            result_id,
            revision: inventory.revision.clone(),
            nonce,
        });
    }
    let result_id = run
        .store
        .allocate_id(IdKind::Result)
        .map_err(BuildError::Store)?;
    let nonce = run.nonces.next_nonce();
    run.index.append(
        &run.dir,
        &json!({"kind": "check_begun", "check": key, "result": result_id.as_str(), "nonce": nonce}),
    )?;
    Ok(CheckInputs {
        result_id,
        revision: inventory.revision.clone(),
        nonce,
    })
}

/// What checking one run needs: the check, its discharge and claim, the inputs it ran with and its outcome.
struct Judged<'r> {
    check: &'r Check,
    discharge: &'r Record,
    obligation: &'r RecordId,
    claim: &'r Claim,
    inputs: &'r CheckInputs,
    outcome: CheckOutcome,
}

/// Decides what a run adds to the build. A run that does not match its inputs, whose control did not fail, or whose
/// verdict is refused, adds only a refusal.
fn judge(run: &Run<'_>, state: &State, judged: Judged<'_>) -> Step<Delta> {
    let Judged {
        check,
        discharge,
        obligation,
        claim,
        inputs,
        outcome,
    } = judged;
    let check_id = check.common.id.clone();
    if let Some(problem) = mismatch(&outcome, check, inputs) {
        return Ok(refused(&check_id, "checks.errored", problem));
    }
    if !outcome.result.counts_as_evidence() {
        let counter = if outcome.result.control_outcome == RunOutcome::Failed {
            "checks.refused_witness"
        } else {
            "checks.refused_control"
        };
        return Ok(refused(
            &check_id,
            counter,
            "the failing control did not fail, or the witness did not reach the case".to_owned(),
        ));
    }
    match decide(&outcome, claim.basis()) {
        Decision::Error => Ok(refused(
            &check_id,
            "checks.errored",
            "the check's run errored".to_owned(),
        )),
        Decision::RefuseInferred => Ok(refused(
            &check_id,
            "checks.refused_inferred_failing",
            "the body fails on an inferred claim".to_owned(),
        )),
        Decision::Accept => accept(
            run,
            state,
            Accepted {
                check,
                discharge,
                obligation,
                claim,
                outcome,
            },
        ),
    }
}

/// What a checked run means for the claim it tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    /// The run did not complete a verdict: its result is not written.
    Error,
    /// A failing body on an inferred claim. Not written, and listed.
    RefuseInferred,
    /// Written. A failing body on a stated claim is also an input to Sources Disagree.
    Accept,
}

/// The decision for a run whose control failed and whose witness reached the case. A passing body is accepted. A failing
/// body is refused on an inferred claim, and on a stated claim it is kept as a Sources Disagree input. A body that errors
/// did not run.
fn decide(outcome: &CheckOutcome, basis: Basis) -> Decision {
    match outcome.result.outcome {
        RunOutcome::Passed => Decision::Accept,
        RunOutcome::Failed if basis == Basis::Stated => Decision::Accept,
        RunOutcome::Failed => Decision::RefuseInferred,
        _ => Decision::Error,
    }
}

/// Why a run's outcome does not match what it was given, or `None` when it matches.
fn mismatch(outcome: &CheckOutcome, check: &Check, inputs: &CheckInputs) -> Option<String> {
    if let Err(OutcomeMismatch { reason }) = outcome.validate_against(inputs) {
        return Some(reason);
    }
    let result = &outcome.result;
    if result.method != check.method || result.method != Method::Trace {
        return Some("the result's method is not the check's method".to_owned());
    }
    if result.common.provenance != Provenance::Engine {
        return Some("the result is not the engine's record".to_owned());
    }
    None
}

/// An accepted run and the records it is written with.
struct Accepted<'r> {
    check: &'r Check,
    discharge: &'r Record,
    obligation: &'r RecordId,
    claim: &'r Claim,
    outcome: CheckOutcome,
}

/// The delta of an accepted check: its check, discharge, result and evidence edge. The run's log is stored here. A failing
/// body on a stated claim is also a Sources Disagree input.
fn accept(run: &Run<'_>, state: &State, accepted: Accepted<'_>) -> Step<Delta> {
    let Accepted {
        check,
        discharge,
        obligation,
        claim,
        outcome,
    } = accepted;
    let check_id = check.common.id.clone();
    let result_id = outcome.result.common.id.clone();
    let evidence = Evidences {
        common: super::claims::common(
            RecordId::new(&format!("evidences-{result_id}-{check_id}"))?,
            &run.revision,
            Provenance::Engine,
        ),
        from: ResultRef::new(result_id.clone()),
        to: CheckRef::new(check_id.clone()),
    };
    let written = vec![
        Record::Check(check.clone()),
        discharge.clone(),
        Record::Result(outcome.result.clone()),
        Record::Evidences(evidence),
    ];
    run.store.put_log(&outcome.log)?;
    let mut out = StageOut {
        written,
        ..StageOut::default()
    };
    out.counts.insert("checks.accepted".to_owned(), 1);
    let disagree = (outcome.result.outcome == RunOutcome::Failed).then(|| DisagreeInput {
        claim: claim.common.id.clone(),
        obligation: obligation.clone(),
        check: check_id,
        result: result_id,
        sources: cited_paths(state, claim),
    });
    Ok(Delta { out, disagree })
}

/// The delta of a check that is not written, with its counter and the reason it is listed.
fn refused(check: &RecordId, counter: &str, reason: String) -> Delta {
    let mut out = StageOut::default();
    out.counts.insert(counter.to_owned(), 1);
    out.rejected.push(Rejected {
        stage: STAGE.to_owned(),
        item: check.to_string(),
        reason,
    });
    Delta {
        out,
        disagree: None,
    }
}

/// Writes a check's records, then its log and its index entry, and then applies it to the state. The index entry is last,
/// so a check whose entry is missing runs again on resume.
fn apply(run: &mut Run<'_>, state: &mut State, key: &str, delta: Delta) -> Step<()> {
    run.put_records(&delta.out.written)?;
    let payload = serde_json_canonicalizer::to_vec(&delta_json(&delta)?)
        .map_err(|error| BuildError::Invariant(error.to_string()))?;
    let log = run.store.put_log(&payload)?;
    run.index.append(
        &run.dir,
        &json!({"kind": "check", "check": key, "log": log.to_string()}),
    )?;
    absorb(state, delta)
}

/// Applies a check's delta that the index already holds: its records are stored again, which writes nothing, and it is
/// applied to the state.
fn restore(run: &Run<'_>, state: &mut State, delta: Delta) -> Step<()> {
    run.put_records(&delta.out.written)?;
    absorb(state, delta)
}

/// Adds a delta to the state. Records and counts are added in order, and the Sources Disagree list stays sorted.
fn absorb(state: &mut State, delta: Delta) -> Step<()> {
    let Delta { out, disagree } = delta;
    state.absorb(out)?;
    if let Some(input) = disagree {
        state.disagree.push(input);
        state.disagree.sort_by(|a, b| a.check.cmp(&b.check));
    }
    Ok(())
}

/// A check's delta as JSON: its stage output, and its Sources Disagree input.
fn delta_json(delta: &Delta) -> Step<Value> {
    let disagree = match &delta.disagree {
        None => Value::Null,
        Some(input) => json!({
            "claim": input.claim.as_str(),
            "obligation": input.obligation.as_str(),
            "check": input.check.as_str(),
            "result": input.result.as_str(),
            "sources": input.sources,
        }),
    };
    Ok(json!({
        "out": stage_to_json(STAGE, &delta.out)?,
        "disagree": disagree,
    }))
}

/// A check's delta, from the log the index names.
fn delta_from(bytes: &[u8]) -> Step<Delta> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| log_error())?;
    let out = value.get("out").ok_or_else(log_error)?;
    let out = stage_from_json(&serde_json::to_vec(out)?)?;
    let disagree = match value.get("disagree") {
        None | Some(Value::Null) => None,
        Some(item) => Some(DisagreeInput {
            claim: id_field(item, "claim")?,
            obligation: id_field(item, "obligation")?,
            check: id_field(item, "check")?,
            result: id_field(item, "result")?,
            sources: serde_json::from_value(item.get("sources").cloned().unwrap_or(Value::Null))
                .map_err(|_| log_error())?,
        }),
    };
    Ok(Delta { out, disagree })
}

fn id_field(item: &Value, name: &str) -> Step<RecordId> {
    let text = item
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(log_error)?;
    RecordId::new(text).map_err(|_| log_error())
}

fn log_error() -> Halt {
    Halt::Failed(BuildError::Journal(
        "a check's log is not a check outcome".to_owned(),
    ))
}

/// The claim an obligation derives from, from the `derives` edges the state holds.
fn claim_of(state: &State, obligation: &RecordId) -> Option<Claim> {
    let claim_id = state.records.values().find_map(|record| match record {
        Record::Derives(edge) if edge.to.id() == obligation => Some(edge.from.id().clone()),
        _ => None,
    })?;
    match state.records.get(&claim_id) {
        Some(Record::Claim(claim)) => Some(claim.clone()),
        _ => None,
    }
}

/// The paths of the files a claim cites, sorted.
fn cited_paths(state: &State, claim: &Claim) -> Vec<String> {
    let mut paths: Vec<String> = state
        .records
        .values()
        .filter_map(|record| match record {
            Record::Cites(Cites { from, to, .. }) if from.id() == &claim.common.id => {
                match state.records.get(to.id()) {
                    Some(Record::Source(Source { path, .. })) => Some(path.as_str().to_owned()),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect();
    paths.sort();
    paths
}
