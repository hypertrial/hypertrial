//! The check round: each check of a network runs once through the runner, and each outcome is validated against its
//! inputs and its log. An outcome that passes or fails is stored with the `evidences` edge that joins it to its check. A
//! check that does not run, or whose outcome is an error, is listed and has no result.

use super::Ports;
use super::error::ReviseError;
use super::ledger::Ledger;
use super::report::CheckError;
use crate::ports::{CheckInputs, CheckOutcome, IdKind};
use hypertrial_contracts::{
    Check, CheckRef, CheckResult, Common, Evidences, Provenance, Purpose, Record, RecordId,
    ResultRef, Revision, RunOutcome, Symbol,
};
use hypertrial_repository::Snapshot;
use std::collections::BTreeMap;

/// What one round of checks produced.
pub(super) struct Round {
    /// The result records and their `evidences` edges, in check order. Not yet stored as objects.
    pub(super) records: Vec<Record>,
    /// The result of each check that passed or failed, keyed by the check's identifier.
    pub(super) runs: BTreeMap<RecordId, CheckResult>,
    /// How many times the runner was asked to run a check, including the runs that did not produce a result.
    pub(super) check_runs: usize,
    /// The checks that did not produce a result, with the reason, in check order.
    pub(super) errors: Vec<CheckError>,
}

/// Runs every check in `checks` against `snapshot` at `revision`, in the order given. `purpose` is given to each run and
/// the outcome is validated with it (O92).
///
/// Each run's result identifier and `evidences` edge identifier are allocated before the runner is called, so a failure
/// to allocate an identifier stops the round before any run it could not record. A run that returns an error, or an
/// outcome whose result is `error`, has not run: it writes no result and is listed in `errors`. Its log, when there is
/// one, is stored, and the reason names the log's digest. A run whose outcome does not belong to its inputs, or whose
/// method is not the check's, fails the round with [`ReviseError::Outcome`].
pub(super) fn run_all(
    ledger: &dyn Ledger,
    snapshot: &Snapshot,
    revision: &Revision,
    purpose: Purpose,
    checks: &[(Check, Vec<Symbol>)],
    ports: &Ports<'_>,
) -> Result<Round, ReviseError> {
    let mut round = Round {
        records: Vec::new(),
        runs: BTreeMap::new(),
        check_runs: 0,
        errors: Vec::new(),
    };
    for (check, subjects) in checks {
        let check_id = check.common.id.clone();
        let result_id = ledger.allocate(IdKind::Result)?;
        let edge_id = evidences_id(&result_id, &check_id)?;
        let inputs = CheckInputs {
            result_id: result_id.clone(),
            revision: revision.clone(),
            nonce: ports.nonces.next_nonce(),
            subjects: subjects.clone(),
            purpose,
        };
        round.check_runs += 1;
        let outcome = match ports.runner.run_check(snapshot, check, &inputs) {
            Ok(outcome) => outcome,
            Err(error) if error.unavailable => {
                return Err(ReviseError::Unavailable {
                    check: check_id,
                    reason: error.reason,
                    run: None,
                });
            }
            Err(error) => {
                round.errors.push(CheckError {
                    check: check_id,
                    reason: error.reason,
                });
                continue;
            }
        };
        validate(&outcome, check, &inputs)?;
        // An errored run's log is not stored: no result names it, so a committed revise would leave it unreferenced.
        // Its reason says only that the run ended in an error.
        if outcome.result.outcome == RunOutcome::Error {
            round.errors.push(CheckError {
                check: check_id,
                reason: "the check ended in an error; its log is not stored".to_owned(),
            });
            continue;
        }
        ledger.put_log(&outcome.log)?;
        let edge = Evidences {
            common: Common {
                id: edge_id,
                revision: revision.clone(),
                provenance: Provenance::Engine,
            },
            from: ResultRef::new(result_id),
            to: CheckRef::new(check_id.clone()),
        };
        round.records.push(Record::Result(outcome.result.clone()));
        round.records.push(Record::Evidences(edge));
        round.runs.insert(check_id, outcome.result);
    }
    Ok(round)
}

/// The identifier of the `evidences` edge from a result to its check: `evidences-<result>-<check>`, the `<kind>-<from>-<to>`
/// form of the spec.
fn evidences_id(result: &RecordId, check: &RecordId) -> Result<RecordId, ReviseError> {
    RecordId::new(&format!("evidences-{result}-{check}"))
        .map_err(|error| ReviseError::Contracts(error.to_string()))
}

/// Refuses an outcome that does not belong to its inputs (the runner's own check, `validate_against_for`), or whose result's
/// method is not the check's method, which `validate_against` does not test.
fn validate(
    outcome: &CheckOutcome,
    check: &Check,
    inputs: &CheckInputs,
) -> Result<(), ReviseError> {
    outcome
        .validate_against_for(inputs, inputs.purpose)
        .map_err(|mismatch| ReviseError::Outcome {
            check: check.common.id.clone(),
            reason: mismatch.reason,
        })?;
    if outcome.result.method != check.method {
        return Err(ReviseError::Outcome {
            check: check.common.id.clone(),
            reason: "the result's method is not the check's method".to_owned(),
        });
    }
    Ok(())
}
