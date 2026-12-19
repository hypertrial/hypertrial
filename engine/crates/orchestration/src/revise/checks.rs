//! The check round: each check of a network runs once through the runner, and each outcome is validated against its
//! inputs and its log, then stored with the `evidences` edge that joins it to its check.

use super::Ports;
use super::error::ReviseError;
use super::ledger::Ledger;
use super::report::CheckError;
use crate::ports::{CheckInputs, CheckOutcome};
use hypertrial_contracts::{
    Check, CheckRef, CheckResult, Common, Evidences, Provenance, Record, RecordId, ResultRef,
    Revision,
};
use hypertrial_repository::Snapshot;
use std::collections::BTreeMap;

/// What one round of checks produced.
pub(super) struct Round {
    /// The result records and their `evidences` edges, in check order. Not yet stored as objects.
    pub(super) records: Vec<Record>,
    /// The result of each check that ran, keyed by the check's identifier.
    pub(super) runs: BTreeMap<RecordId, CheckResult>,
    /// How many times the runner was asked to run a check, including the runs that did not run.
    pub(super) check_runs: usize,
    /// The checks that did not run, with the reason the runner gave, in check order.
    pub(super) errors: Vec<CheckError>,
}

/// Runs every check in `checks` against `snapshot` at `revision`, in the order given. A run that returns an error has
/// not run, so it writes no result. A run whose outcome does not match its inputs, or whose log does not match the
/// digest in its result, fails the round.
///
/// Each validated log is stored at once. Results and edges are returned, and the caller stores them with the network.
pub(super) fn run_all(
    ledger: &dyn Ledger,
    snapshot: &Snapshot,
    revision: &Revision,
    checks: &[Check],
    ports: &Ports<'_>,
) -> Result<Round, ReviseError> {
    let mut round = Round {
        records: Vec::new(),
        runs: BTreeMap::new(),
        check_runs: 0,
        errors: Vec::new(),
    };
    for check in checks {
        let check_id = check.common.id.clone();
        let inputs = CheckInputs {
            result_id: result_id(&check_id, revision)?,
            revision: revision.clone(),
            nonce: ports.nonces.next_nonce(),
        };
        round.check_runs += 1;
        let outcome = match ports.runner.run_check(snapshot, check, &inputs) {
            Ok(outcome) => outcome,
            Err(error) => {
                round.errors.push(CheckError {
                    check: check_id,
                    reason: error.reason,
                });
                continue;
            }
        };
        validate(&outcome, check, &inputs)?;
        ledger.put_log(&outcome.log)?;
        let edge = Evidences {
            common: Common {
                id: evidences_id(&inputs.result_id)?,
                revision: revision.clone(),
                provenance: Provenance::Engine,
            },
            from: ResultRef::new(inputs.result_id.clone()),
            to: CheckRef::new(check_id.clone()),
        };
        round.records.push(Record::Result(outcome.result.clone()));
        round.records.push(Record::Evidences(edge));
        round.runs.insert(check_id, outcome.result);
    }
    Ok(round)
}

/// The identifier of a result: the check's identifier and the first twelve digits of the revision. A revision has at
/// most one result per check, so the identifier is unique within a network.
///
/// The store's allocator has no kind for results, so the identifier is derived here.
pub(super) fn result_id(check: &RecordId, revision: &Revision) -> Result<RecordId, ReviseError> {
    let prefix = &revision.as_str()[..12];
    RecordId::new(&format!("res-{check}-{prefix}"))
        .map_err(|error| ReviseError::Contracts(error.to_string()))
}

/// The identifier of the `evidences` edge of a result. Each result has exactly one such edge.
fn evidences_id(result: &RecordId) -> Result<RecordId, ReviseError> {
    RecordId::new(&format!("evidences-{result}"))
        .map_err(|error| ReviseError::Contracts(error.to_string()))
}

/// Refuses an outcome whose result is not the one its inputs asked for, whose method is not the check's, or whose log
/// does not hash to the digest the result names.
fn validate(
    outcome: &CheckOutcome,
    check: &Check,
    inputs: &CheckInputs,
) -> Result<(), ReviseError> {
    let refuse = |reason: &str| ReviseError::Outcome {
        check: check.common.id.clone(),
        reason: reason.to_owned(),
    };
    if outcome.result.common.id != inputs.result_id {
        return Err(refuse("the result is not the identifier its inputs gave"));
    }
    if outcome.result.common.revision != inputs.revision {
        return Err(refuse("the result is not at the revision it was run at"));
    }
    if outcome.result.method != check.method {
        return Err(refuse("the result's method is not the check's method"));
    }
    if !outcome.log_matches_result() {
        return Err(refuse("the log does not hash to the result's log digest"));
    }
    Ok(())
}
