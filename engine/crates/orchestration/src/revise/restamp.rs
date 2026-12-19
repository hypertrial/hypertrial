//! Re-stamping: a network holds one revision, so the records of one revision are written again at the next. Results are
//! never re-stamped; they are run again at the new revision.

use super::error::ReviseError;
use hypertrial_contracts::{Assumption, Claim, Common, Obligation, Record, RecordId, Revision};
use hypertrial_repository::Snapshot;
use std::collections::BTreeSet;

/// The record at `revision`, with the same identifier and content, except for these:
///
/// - The revision is the new one. A claim keeps its status: the status rule (decision's `corroborate_all`) judges every
///   claim at the new revision and writes the status it returns, so a corroborated claim is not reset here.
/// - A source's content digest is the digest of its whole file in `snapshot`. Its lines are kept. A source in `missing`
///   keeps the digest it had, because its file or its lines are not in `snapshot`; the report lists it.
///
/// Fails with [`ReviseError::Internal`] when a source that is not in `missing` has no file in `snapshot`, and for a result,
/// which is never re-stamped.
pub(super) fn restamp(
    record: &Record,
    revision: &Revision,
    snapshot: &Snapshot,
    missing: &BTreeSet<RecordId>,
) -> Result<Record, ReviseError> {
    let mut common: Common = record.common().clone();
    common.revision = revision.clone();
    let stamped = match record {
        Record::Claim(claim) => Record::Claim(
            Claim::new(
                common,
                claim.subject().clone(),
                claim.basis(),
                claim.status(),
                claim.statement().clone(),
            )
            .map_err(|error| ReviseError::Contracts(error.to_string()))?,
        ),
        Record::Assumption(assumption) => Record::Assumption(Assumption::new(
            common,
            assumption.statement().clone(),
            assumption.invalidated_when().clone(),
        )),
        Record::Obligation(obligation) => {
            Record::Obligation(Obligation::new(common, obligation.statement().clone()))
        }
        Record::Source(source) => {
            let mut next = source.clone();
            next.common = common;
            if !missing.contains(&source.common.id) {
                let file = snapshot.file(&source.path).ok_or_else(|| {
                    ReviseError::Internal(format!(
                        "{} is not in the snapshot and is not listed as missing",
                        source.path
                    ))
                })?;
                next.content_digest = file.digest();
            }
            Record::Source(next)
        }
        Record::Check(check) => {
            let mut next = check.clone();
            next.common = common;
            Record::Check(next)
        }
        Record::DependsOn(edge) => {
            let mut next = edge.clone();
            next.common = common;
            Record::DependsOn(next)
        }
        Record::RestsOn(edge) => {
            let mut next = edge.clone();
            next.common = common;
            Record::RestsOn(next)
        }
        Record::Cites(edge) => {
            let mut next = edge.clone();
            next.common = common;
            Record::Cites(next)
        }
        Record::Derives(edge) => {
            let mut next = edge.clone();
            next.common = common;
            Record::Derives(next)
        }
        Record::Discharges(edge) => {
            let mut next = edge.clone();
            next.common = common;
            Record::Discharges(next)
        }
        Record::Succeeds(edge) => {
            let mut next = edge.clone();
            next.common = common;
            Record::Succeeds(next)
        }
        Record::Result(_) | Record::Evidences(_) => {
            return Err(ReviseError::Internal(format!(
                "{} is a result or evidence edge, which is never re-stamped",
                record.id()
            )));
        }
        _ => {
            return Err(ReviseError::Internal(format!(
                "{} has a kind this loop does not know",
                record.id()
            )));
        }
    };
    Ok(stamped)
}
