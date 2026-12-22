//! The errors of the check and revision loops.

use crate::Error as StoreError;
use crate::report::Environment;
use hypertrial_contracts::{Digest, RecordId, Revision};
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
    /// The base snapshot or the given snapshot does not match the network it is used with, or the revision is already
    /// committed from another base.
    Base {
        /// What does not match.
        reason: String,
    },
    /// A check's outcome does not belong to its inputs, or its method is not the check's. The outcome is refused, and
    /// nothing is committed.
    Outcome {
        /// The check whose outcome was refused.
        check: RecordId,
        /// What is wrong with it.
        reason: String,
    },
    /// `check` was asked to rewrite a revision that a later network names as its previous. Rewriting it would change
    /// the network the later one was built from, so the head is not moved.
    Superseded {
        /// The revision that was asked to be checked.
        revision: Revision,
        /// The digest of the stored network that names it as previous.
        successor: Digest,
    },
    /// The changed tree is at the revision of the base.
    SameRevision(Revision),
    /// The base's checks were made under another environment than this runner's, or their environment is not recorded.
    /// Behavior Changed compares a result at the base with one at the new revision, so a difference of harness or image
    /// may be the environment's and not the change's. Nothing was run or committed.
    Environment {
        /// The base revision, whose head records the environment.
        base: Revision,
        /// The environment the base's head records, or `None` when it records none. Boxed to keep `ReviseError` small.
        recorded: Option<Box<Environment>>,
        /// The environment of this runner. Boxed to keep `ReviseError` small.
        runner: Box<Environment>,
        /// The digest of a stored network whose `previous` is the base's head, when one exists. `check` refuses such a
        /// revision, so the base cannot be checked under this runner.
        successor: Option<Digest>,
    },
    /// The check runner is unavailable. Nothing was committed: no network and no head were written, and the command can be
    /// run again once the runner is back.
    Unavailable {
        /// The check that found the runner unavailable.
        check: RecordId,
        /// Why, as the runner reported it.
        reason: String,
    },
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
            Self::Superseded {
                revision,
                successor,
            } => write!(
                f,
                "revision {revision} is the previous revision of stored network {successor}, so its head is not rewritten"
            ),
            Self::SameRevision(revision) => {
                write!(f, "the change is at the base revision {revision}")
            }
            Self::Environment {
                base,
                recorded,
                runner,
                successor,
            } => {
                match recorded {
                    Some(recorded) => write!(
                        f,
                        "the checks of base {base} ran under {recorded}, and this runner is {runner}"
                    )?,
                    None => write!(
                        f,
                        "the environment of base {base} is not recorded, and this runner is {runner}"
                    )?,
                }
                match successor {
                    None => write!(f, "; run `check` on {base} under this runner first"),
                    Some(successor) => write!(
                        f,
                        "; {base} has the successor network {successor}, and `check` refuses a revision that has one, so build the base in a new state directory under this runner"
                    ),
                }
            }
            Self::Unavailable { check, reason } => write!(
                f,
                "the check runner is unavailable at check {check}, so nothing was committed: {reason}"
            ),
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
