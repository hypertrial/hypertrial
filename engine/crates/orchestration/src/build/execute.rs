//! Stage S5: execute. No model is called. Each held check runs through the [`CheckRunner`] port at revision 1, and is written
//! only when its outcome is sound: the failing control failed, the witness reached the case, the log is the one the result
//! names, and the result matches the inputs it was run with.
//!
//! The decision for a failing body is in one function, [`decide`], because the design leaves it open. A failing body on an
//! inferred claim is refused and listed. On a stated claim it is kept and listed as an input to Sources Disagree.

use super::inventory::Inventory;
use super::state::{DisagreeInput, Rejected, StageOut, State};
use super::{BuildError, Halt, Run, Step};
use crate::ports::{CheckInputs, CheckOutcome};
use hypertrial_contracts::{
    Basis, Check, CheckRef, Cites, Claim, Evidences, Method, Provenance, Record, RecordId,
    ResultRef, RunOutcome, Source,
};
use std::collections::BTreeMap;

/// The name a rejected check carries in the rejected list.
const STAGE: &str = "checks-run";

/// Runs every held check, in identifier order, and writes the accepted ones.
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
    let short = inventory.revision.as_str()[..12].to_owned();
    for check in checks {
        let check_id = check.common.id.clone();
        let Some(Record::Discharges(discharge)) = discharges.get(&check_id) else {
            return Err(Halt::Failed(BuildError::Invariant(format!(
                "check {check_id} has no discharge"
            ))));
        };
        let obligation = discharge.to.id().clone();
        let Some(claim) = claim_of(state, &obligation) else {
            return Err(Halt::Failed(BuildError::Invariant(format!(
                "obligation {obligation} has no claim"
            ))));
        };
        let inputs = CheckInputs {
            result_id: RecordId::new(&format!("res-{check_id}-{short}"))?,
            revision: inventory.revision.clone(),
            nonce: run.nonces.next_nonce(),
        };
        let outcome = match run.checks.run_check(&inventory.snapshot, &check, &inputs) {
            Ok(outcome) => outcome,
            Err(error) => {
                refuse(state, &check_id, "checks.errored", error.reason);
                continue;
            }
        };
        if let Some(problem) = mismatch(&outcome, &check, &inputs) {
            refuse(state, &check_id, "checks.errored", problem);
            continue;
        }
        if !outcome.result.counts_as_evidence() {
            let counter = if outcome.result.control_outcome == RunOutcome::Failed {
                "checks.refused_witness"
            } else {
                "checks.refused_control"
            };
            refuse(
                state,
                &check_id,
                counter,
                "the failing control did not fail, or the witness did not reach the case"
                    .to_owned(),
            );
            continue;
        }
        match decide(&outcome, claim.basis()) {
            Decision::Error => refuse(
                state,
                &check_id,
                "checks.errored",
                "the check's run errored".to_owned(),
            ),
            Decision::RefuseInferred => refuse(
                state,
                &check_id,
                "checks.refused_inferred_failing",
                "the body fails on an inferred claim".to_owned(),
            ),
            Decision::Accept => accept(
                run,
                state,
                Accepted {
                    check: &check,
                    discharge: &discharges[&check_id],
                    obligation: &obligation,
                    claim: &claim,
                    outcome,
                },
            )?,
        }
    }
    Ok(())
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
    let result = &outcome.result;
    if !outcome.log_matches_result() {
        return Some("the log digest does not match the result".to_owned());
    }
    if result.common.id != inputs.result_id {
        return Some("the result has another identifier than the one it was given".to_owned());
    }
    if result.common.revision != inputs.revision {
        return Some("the result is at another revision than the one it was given".to_owned());
    }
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

/// Writes an accepted check with its discharge, its result, the evidence edge and the log. A failing body on a stated
/// claim is also listed as a Sources Disagree input.
fn accept(run: &mut Run<'_>, state: &mut State, accepted: Accepted<'_>) -> Step<()> {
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
    let disagree = outcome.result.outcome == RunOutcome::Failed;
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
    run.put_records(&out.written)?;
    state.absorb(out)?;
    if disagree {
        let sources = cited_paths(state, claim);
        state.disagree.push(DisagreeInput {
            claim: claim.common.id.clone(),
            obligation: obligation.clone(),
            check: check_id,
            result: result_id,
            sources,
        });
        state.disagree.sort_by(|a, b| a.check.cmp(&b.check));
    }
    Ok(())
}

/// Lists a check that did not produce an accepted result, with its counter.
fn refuse(state: &mut State, check: &RecordId, counter: &str, reason: String) {
    state.count(counter, 1);
    state.rejected.push(Rejected {
        stage: STAGE.to_owned(),
        item: check.to_string(),
        reason,
    });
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
