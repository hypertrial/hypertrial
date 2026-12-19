//! Re-stamping: a network holds one revision, so the records of one revision are written again at the next. Results are
//! never re-stamped; they are run again at the new revision.

use super::error::ReviseError;
use hypertrial_contracts::{Assumption, Claim, ClaimStatus, Common, Obligation, Record, Revision};
use hypertrial_repository::Snapshot;

/// The record at `revision`, with the same identifier and content. Two things change:
///
/// - A claim that is `corroborated` is written as `observed`. The status rule then judges it again at the new revision,
///   so a claim whose checks still pass is corroborated again, and one whose checks no longer pass is not.
/// - A source's content digest is the digest of its whole file in `snapshot`. Its lines are kept.
///
/// Fails with [`ReviseError::MissingSource`] when a cited file is not in `snapshot`, and with
/// [`ReviseError::Internal`] for a result, which is never re-stamped.
pub(super) fn restamp(
    record: &Record,
    revision: &Revision,
    snapshot: &Snapshot,
) -> Result<Record, ReviseError> {
    let mut common: Common = record.common().clone();
    common.revision = revision.clone();
    let stamped = match record {
        Record::Claim(claim) => {
            let status = match claim.status() {
                ClaimStatus::Corroborated => ClaimStatus::Observed,
                other => other,
            };
            Record::Claim(
                Claim::new(
                    common,
                    claim.subject().clone(),
                    claim.basis(),
                    status,
                    claim.statement().clone(),
                )
                .map_err(|error| ReviseError::Contracts(error.to_string()))?,
            )
        }
        Record::Assumption(assumption) => Record::Assumption(Assumption::new(
            common,
            assumption.statement().clone(),
            assumption.invalidated_when().clone(),
        )),
        Record::Obligation(obligation) => {
            Record::Obligation(Obligation::new(common, obligation.statement().clone()))
        }
        Record::Source(source) => {
            let file = snapshot
                .file(&source.path)
                .ok_or_else(|| ReviseError::MissingSource {
                    path: source.path.to_string(),
                })?;
            let mut next = source.clone();
            next.common = common;
            next.content_digest = file.digest();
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
