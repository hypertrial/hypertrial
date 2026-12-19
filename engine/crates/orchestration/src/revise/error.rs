//! The errors of the check and revision loops.

use crate::Error as StoreError;
use hypertrial_contracts::{RecordId, Revision};
use hypertrial_decision::DecisionError;
use hypertrial_evidence::EvidenceError;
use hypertrial_repository::RepositoryError;
use std::fmt;

/// An error from the check or revision loop. A loop that fails before it commits writes no head, so the base head stays
/// in force. Objects it stored before the failure are unnamed by any network and are harmless.
#[derive(Debug)]
#[non_exhaustive]
pub enum ReviseError {
    /// The store failed to read or write.
    Store(StoreError),
    /// The repository layer failed: a change could not be applied, or a snapshot could not be read or indexed.
    Repository(RepositoryError),
    /// The decision crate refused its input.
    Decision(DecisionError),
    /// The evidence crate refused its input.
    Evidence(EvidenceError),
    /// A record, network or identifier could not be built.
    Contracts(String),
    /// The base snapshot or the given snapshot does not match the network it is used with.
    Base {
        /// What does not match.
        reason: String,
    },
    /// A check's outcome does not match its inputs, or its log does not match its digest. The outcome is refused.
    Outcome {
        /// The check whose outcome was refused.
        check: RecordId,
        /// What is wrong with it.
        reason: String,
    },
    /// A cited file is not in the snapshot, so its source cannot be stamped at the new revision.
    MissingSource {
        /// The cited path.
        path: String,
    },
    /// The changed tree is at the revision of the base.
    SameRevision(Revision),
    /// An internal invariant does not hold. This is a bug in the loop, and nothing was committed.
    Internal(String),
}

impl fmt::Display for ReviseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "store: {error}"),
            Self::Repository(error) => write!(f, "repository: {error}"),
            Self::Decision(error) => write!(f, "decision: {error}"),
            Self::Evidence(error) => write!(f, "evidence: {error}"),
            Self::Contracts(reason) => write!(f, "contracts: {reason}"),
            Self::Base { reason } => write!(f, "base: {reason}"),
            Self::Outcome { check, reason } => write!(f, "check {check}: {reason}"),
            Self::MissingSource { path } => write!(f, "cited file is not in the snapshot: {path}"),
            Self::SameRevision(revision) => {
                write!(f, "the change is at the base revision {revision}")
            }
            Self::Internal(reason) => write!(f, "internal: {reason}"),
        }
    }
}

impl std::error::Error for ReviseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(error) => Some(error),
            Self::Repository(error) => Some(error),
            Self::Decision(error) => Some(error),
            Self::Evidence(error) => Some(error),
            _ => None,
        }
    }
}

impl From<StoreError> for ReviseError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<RepositoryError> for ReviseError {
    fn from(error: RepositoryError) -> Self {
        Self::Repository(error)
    }
}

impl From<DecisionError> for ReviseError {
    fn from(error: DecisionError) -> Self {
        Self::Decision(error)
    }
}

impl From<EvidenceError> for ReviseError {
    fn from(error: EvidenceError) -> Self {
        Self::Evidence(error)
    }
}
