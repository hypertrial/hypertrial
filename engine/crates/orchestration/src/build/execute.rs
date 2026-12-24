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
    Basis, Check, CheckRef, Cites, Claim, Digest, Evidences, Method, Provenance, Purpose, Record,
    RecordId, ResultRef, Revision, RunOutcome, Source, Symbol,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The name a rejected check carries in the rejected list.
const STAGE: &str = "checks-run";

/// What one check adds to the build: the stage output it contributes, its Sources Disagree input when it has one, and
/// the outcome of its run when it had one. The outcome is what a resume decides the check again from.
struct Delta {
    out: StageOut,
    disagree: Option<DisagreeInput>,
    outcome: Option<CheckOutcome>,
}

/// The records a check is judged against: the check, its discharge, the obligation it tests and the claim that derives it.
struct Target<'r> {
    check: &'r Check,
    discharge: &'r Record,
    obligation: &'r RecordId,
    claim: &'r Claim,
}

/// Runs every held check, in identifier order, and writes the accepted ones. A check the index already holds is
/// re-derived from its stored log, and the log must decide exactly what the stored entry says.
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
        let target = Target {
            check: &check,
            discharge,
            obligation: &obligation,
            claim: &claim,
        };
        if let Some(log) = run.index.check(&key) {
            let line = run.index.check_line(&key).ok_or_else(|| {
                Halt::Failed(BuildError::Invariant(format!(
                    "check {key} is indexed but has no line"
                )))
            })?;
            let delta = reuse(run, inventory, state, &key, line, &log, &target)?;
            restore(run, state, delta)?;
            continue;
        }
        run.environment_ready()?;
        let inputs = begin(
            run,
            &inventory.revision,
            &key,
            vec![claim.subject().clone()],
            Purpose::Base,
        )?;
        let delta = match run.checks.run_check(inventory.snapshot, &check, &inputs) {
            Ok(outcome) => judge(run, state, &target, &inputs, outcome)?,
            // An unavailable runner stops the stage. The begun entry stays, so a resumed build runs this check again under
            // the same identifiers, and nothing is recorded for it.
            Err(error) if error.unavailable => {
                return Err(Halt::Stop {
                    stage: "execute",
                    reason: format!(
                        "the check runner is unavailable at {check_id}: {}",
                        error.reason
                    ),
                });
            }
            Err(error) => refused(&check_id, "checks.errored", error.reason),
        };
        apply(run, state, &key, delta)?;
    }
    Ok(())
}

/// The inputs of a check's run. A check that began and did not complete keeps the identifiers it began with. Otherwise
/// they are new, and they are recorded in the index before the run starts.
pub(crate) fn begin(
    run: &mut Run<'_>,
    revision: &Revision,
    key: &str,
    subjects: Vec<Symbol>,
    purpose: Purpose,
) -> Step<CheckInputs> {
    if let Some((result_id, nonce)) = run.index.begun(key) {
        return Ok(CheckInputs {
            result_id,
            revision: revision.clone(),
            nonce,
            subjects,
            purpose,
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
        revision: revision.clone(),
        nonce,
        subjects,
        purpose,
    })
}

/// Re-derives a completed check from the log the index names, as a fresh run would decide it, and returns the delta it
/// decides. The stored log must equal that delta, or the index line is refused with [`BuildError::Index`] naming the line.
///
/// A run that returned an error has no outcome to decide again. Its stored refusal is accepted only in the shape the
/// engine writes for that case: no records, the `checks.errored` count alone, and a begun entry. This is the one reuse
/// that is not re-derived (see the crate's README, resume trust boundary).
fn reuse(
    run: &Run<'_>,
    inventory: &Inventory,
    state: &State,
    key: &str,
    line: usize,
    log: &Digest,
    target: &Target<'_>,
) -> Step<Delta> {
    let refuse = |reason: String| Halt::Failed(BuildError::Index { line, reason });
    let bytes = run
        .store
        .get_log(log)
        .map_err(|error| refuse(format!("its log {log} cannot be read: {error}")))?;
    let stored: Value = serde_json::from_slice(&bytes)
        .map_err(|_| refuse("its log is not a check record".to_owned()))?;
    if stored.get("check").and_then(Value::as_str) != Some(key) {
        return Err(refuse(format!("its log is not the log of check {key}")));
    }
    let stored_delta = delta_from(&bytes).map_err(|_| refuse("its log is not valid".to_owned()))?;
    let Some(result_value) = stored.get("result").filter(|value| !value.is_null()) else {
        let errored = stored_delta.out.written.is_empty()
            && stored_delta.disagree.is_none()
            && stored_delta.out.counts == BTreeMap::from([("checks.errored".to_owned(), 1)])
            && run.index.begun(key).is_some();
        return if errored {
            Ok(stored_delta)
        } else {
            Err(refuse(
                "its log records no run, and is not the refusal of an errored run".to_owned(),
            ))
        };
    };
    let Ok(Record::Result(result)) = Record::from_value(result_value) else {
        return Err(refuse("its result is not a check result".to_owned()));
    };
    let Some((result_id, nonce)) = run.index.begun(key) else {
        return Err(refuse(format!("check {key} has no begun entry")));
    };
    let outcome_log = run
        .store
        .get_log(&result.log_digest)
        .map_err(|error| refuse(format!("the result's log cannot be read: {error}")))?;
    let inputs = CheckInputs {
        result_id,
        revision: inventory.revision.clone(),
        nonce,
        subjects: vec![target.claim.subject().clone()],
        purpose: Purpose::Base,
    };
    let outcome = CheckOutcome {
        result,
        log: outcome_log,
    };
    let fresh = judge(run, state, target, &inputs, outcome)?;
    if delta_json(&fresh, key)? != stored {
        return Err(refuse(
            "the stored check does not match what its stored run decides".to_owned(),
        ));
    }
    Ok(fresh)
}

/// Decides what a run adds to the build. A run that does not match its inputs, whose control did not fail, or whose
/// verdict is refused, adds only a refusal. The outcome is kept in the delta, so the log of the run can be stored.
fn judge(
    run: &Run<'_>,
    state: &State,
    target: &Target<'_>,
    inputs: &CheckInputs,
    outcome: CheckOutcome,
) -> Step<Delta> {
    let check_id = target.check.common.id.clone();
    let delta = if let Some(problem) = mismatch(&outcome, target.check, inputs) {
        refused(&check_id, "checks.errored", problem)
    } else if !outcome.result.counts_as_evidence() {
        let counter = if outcome.result.control_outcome == RunOutcome::Failed {
            "checks.refused_witness"
        } else {
            "checks.refused_control"
        };
        refused(
            &check_id,
            counter,
            "the failing control did not fail, or the witness did not reach the case".to_owned(),
        )
    } else {
        let decision = decide(outcome.result.outcome, target.claim.basis());
        match refusal(decision) {
            Some((counter, reason)) => refused(&check_id, counter, reason.to_owned()),
            None => accept(run, state, target, &outcome)?,
        }
    };
    Ok(Delta {
        outcome: Some(outcome),
        ..delta
    })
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
/// did not run. A failing body whose mismatch is before the first step that entered a subject, or with no step that entered
/// one, never reaches here: the adapters crate refuses it as an error, under the body rule (O76).
fn decide(outcome: RunOutcome, basis: Basis) -> Decision {
    match outcome {
        RunOutcome::Passed => Decision::Accept,
        RunOutcome::Failed if basis == Basis::Stated => Decision::Accept,
        RunOutcome::Failed => Decision::RefuseInferred,
        _ => Decision::Error,
    }
}

/// The counter and the reason of a check the decision refuses, or `None` when the decision accepts it.
fn refusal(decision: Decision) -> Option<(&'static str, &'static str)> {
    match decision {
        Decision::Error => Some(("checks.errored", "the check's run errored")),
        Decision::RefuseInferred => Some((
            "checks.refused_inferred_failing",
            "the body fails on an inferred claim",
        )),
        Decision::Accept => None,
    }
}

/// Why a run's outcome does not match what it was given, or `None` when it matches. The reach rule is the one of the purpose the
/// run was given (O92).
pub(crate) fn mismatch(
    outcome: &CheckOutcome,
    check: &Check,
    inputs: &CheckInputs,
) -> Option<String> {
    if let Err(OutcomeMismatch { reason }) = outcome.validate_against_for(inputs, inputs.purpose) {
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

/// The delta of an accepted check: its check, discharge, result and evidence edge. A failing body on a stated claim is
/// also a Sources Disagree input.
fn accept(
    run: &Run<'_>,
    state: &State,
    target: &Target<'_>,
    outcome: &CheckOutcome,
) -> Step<Delta> {
    let check_id = target.check.common.id.clone();
    let result_id = outcome.result.common.id.clone();
    let disagree = disagree_input(
        outcome.result.outcome,
        &target.claim.common.id,
        target.obligation,
        &check_id,
        &result_id,
        || cited_paths(state, target.claim),
    );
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
        Record::Check(target.check.clone()),
        target.discharge.clone(),
        Record::Result(outcome.result.clone()),
        Record::Evidences(evidence),
    ];
    let mut out = StageOut {
        written,
        ..StageOut::default()
    };
    out.counts.insert("checks.accepted".to_owned(), 1);
    Ok(Delta {
        out,
        disagree,
        outcome: None,
    })
}

/// The Sources Disagree input an accepted run adds: a failing body is one, and a passing body is not. The sources are read
/// only for a failing body, since a passing body does not scan the records for them.
fn disagree_input(
    outcome: RunOutcome,
    claim: &RecordId,
    obligation: &RecordId,
    check: &RecordId,
    result: &RecordId,
    sources: impl FnOnce() -> Vec<String>,
) -> Option<DisagreeInput> {
    (outcome == RunOutcome::Failed).then(|| DisagreeInput {
        claim: claim.clone(),
        obligation: obligation.clone(),
        check: check.clone(),
        result: result.clone(),
        sources: sources(),
    })
}

/// The delta of a check that is not written, with its counter and the reason it is listed.
fn refused(check: &RecordId, counter: &str, reason: String) -> Delta {
    let mut out = StageOut::default();
    out.counts.insert(counter.to_owned(), 1);
    out.rejected.push(Rejected {
        stage: STAGE.to_owned(),
        item: check.to_string(),
        reason,
        record: None,
    });
    Delta {
        out,
        disagree: None,
        outcome: None,
    }
}

/// Writes a check's records and its run's log, then its log and its index entry, and then applies it to the state. The
/// index entry is last, so a check whose entry is missing runs again on resume. The entry names the check's log, the log
/// of its run (when it had one) and the records it wrote, so `verify` finds them referenced.
fn apply(run: &mut Run<'_>, state: &mut State, key: &str, delta: Delta) -> Step<()> {
    run.put_records(&delta.out.written)?;
    let outcome = match &delta.outcome {
        Some(outcome) => Some(run.store.put_log(&outcome.log)?.to_string()),
        None => None,
    };
    let mut records = Vec::with_capacity(delta.out.written.len());
    for record in &delta.out.written {
        records.push(record.digest()?.to_string());
    }
    let payload = serde_json_canonicalizer::to_vec(&delta_json(&delta, key)?)
        .map_err(|error| BuildError::Invariant(error.to_string()))?;
    let log = run.store.put_log(&payload)?;
    run.index.append(
        &run.dir,
        &json!({
            "kind": "check",
            "check": key,
            "log": log.to_string(),
            "outcome": outcome,
            "records": records,
        }),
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
    let Delta { out, disagree, .. } = delta;
    state.absorb(out)?;
    if let Some(input) = disagree {
        state.disagree.push(input);
        state.disagree.sort_by(|a, b| a.check.cmp(&b.check));
    }
    Ok(())
}

/// A check's log as JSON: the check it is for, its stage output, its Sources Disagree input, and the result of its run.
fn delta_json(delta: &Delta, key: &str) -> Step<Value> {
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
    let result = match &delta.outcome {
        None => Value::Null,
        Some(outcome) => serde_json::to_value(Record::Result(outcome.result.clone()))
            .map_err(|error| BuildError::Invariant(error.to_string()))?,
    };
    Ok(json!({
        "check": key,
        "out": stage_to_json(STAGE, &delta.out)?,
        "disagree": disagree,
        "result": result,
    }))
}

/// A check's delta, from the log the index names. The result is not read here: [`reuse`] decides the check again from it.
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
    Ok(Delta {
        out,
        disagree,
        outcome: None,
    })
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
pub(super) fn claim_of(state: &State, obligation: &RecordId) -> Option<Claim> {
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
pub(super) fn cited_paths(state: &State, claim: &Claim) -> Vec<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> RecordId {
        RecordId::new(text).expect("an identifier")
    }

    #[test]
    fn a_failing_body_on_an_inferred_claim_is_refused() {
        assert_eq!(
            decide(RunOutcome::Failed, Basis::Inferred),
            Decision::RefuseInferred
        );
    }

    #[test]
    fn a_failing_body_on_a_stated_claim_is_accepted_and_is_a_sources_disagree_input() {
        assert_eq!(decide(RunOutcome::Failed, Basis::Stated), Decision::Accept);
        let input = disagree_input(
            RunOutcome::Failed,
            &id("clm-0001"),
            &id("obl-0001"),
            &id("chk-0001"),
            &id("res-0001"),
            || vec!["waiting_queue/__init__.py".to_owned()],
        )
        .expect("a failing body is a disagreement input");
        assert_eq!(input.claim, id("clm-0001"));
        assert_eq!(input.obligation, id("obl-0001"));
        assert_eq!(input.check, id("chk-0001"));
        assert_eq!(input.result, id("res-0001"));
        assert_eq!(input.sources, vec!["waiting_queue/__init__.py".to_owned()]);
    }

    #[test]
    fn a_passing_body_is_accepted_on_either_basis_and_is_not_a_disagreement_input() {
        for basis in [Basis::Stated, Basis::Inferred] {
            assert_eq!(decide(RunOutcome::Passed, basis), Decision::Accept);
        }
        assert_eq!(
            disagree_input(
                RunOutcome::Passed,
                &id("clm-0001"),
                &id("obl-0001"),
                &id("chk-0001"),
                &id("res-0001"),
                || panic!("a passing body reads no sources"),
            ),
            None
        );
    }

    #[test]
    fn a_failing_body_on_an_inferred_claim_is_refused_with_its_counter_and_reason() {
        assert_eq!(
            refusal(Decision::RefuseInferred),
            Some((
                "checks.refused_inferred_failing",
                "the body fails on an inferred claim"
            ))
        );
    }

    #[test]
    fn an_errored_run_is_refused_with_its_counter_and_reason() {
        assert_eq!(
            refusal(Decision::Error),
            Some(("checks.errored", "the check's run errored"))
        );
    }

    #[test]
    fn an_accepted_run_is_not_refused() {
        assert_eq!(refusal(Decision::Accept), None);
    }

    #[test]
    fn an_errored_body_is_not_decided() {
        assert_eq!(decide(RunOutcome::Error, Basis::Stated), Decision::Error);
        assert_eq!(decide(RunOutcome::Error, Basis::Inferred), Decision::Error);
    }

    /// A passing body that reaches none of the subjects is judged by its run's purpose: a changed run need not reach one, and a
    /// base run must (O92). The purpose is the run's own, not base's.
    #[test]
    fn a_changed_run_judges_a_passing_body_that_reaches_no_subject_and_a_base_run_does_not() {
        use hypertrial_contracts::{
            Artifact, Call, CallStep, CheckResult, Common, Correspondence, Coverage,
            CoverageDegree, Expectation, Method, RunOutcome, Scalar, Step, Trace, Value as Sample,
        };
        let revision = Revision::new(&"a".repeat(40)).expect("a revision");
        let trace = Trace::new(vec![Step::Call(CallStep {
            call: Call {
                operation: Symbol::new("pkg.Queue.put").expect("a symbol"),
                args: vec![Sample::Scalar(Scalar::Null)],
            },
            save: None,
            expect: Expectation::Returns(Sample::Scalar(Scalar::Null)),
            observations: Vec::new(),
        })])
        .expect("a trace");
        let check = Check {
            common: Common {
                id: id("chk-0001"),
                revision: revision.clone(),
                provenance: Provenance::Engine,
            },
            method: Method::Trace,
            body: trace.clone(),
            failing_control: trace.clone(),
            witness: trace,
        };
        let log = b"the log";
        let outcome = CheckOutcome {
            result: CheckResult {
                common: Common {
                    id: id("res-0001"),
                    revision: revision.clone(),
                    provenance: Provenance::Engine,
                },
                outcome: RunOutcome::Passed,
                control_outcome: RunOutcome::Failed,
                witness_reached: true,
                artifact: Artifact::Source,
                method: Method::Trace,
                coverage: Coverage::new(CoverageDegree::None, Vec::new(), Vec::new())
                    .expect("a coverage"),
                correspondence: Correspondence::Unknown,
                log_digest: Digest::of_bytes(log),
            },
            log: log.to_vec(),
        };
        let inputs = |purpose| CheckInputs {
            result_id: id("res-0001"),
            revision: revision.clone(),
            nonce: "nonce-000000".to_owned(),
            subjects: vec![Symbol::new("pkg.Queue.put").expect("a symbol")],
            purpose,
        };
        assert_eq!(mismatch(&outcome, &check, &inputs(Purpose::Changed)), None);
        assert!(mismatch(&outcome, &check, &inputs(Purpose::Base)).is_some());
    }
}
