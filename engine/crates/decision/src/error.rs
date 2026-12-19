//! The typed errors of the decision functions. A function returns one of these rather than panicking.

use hypertrial_contracts::{InvalidValue, RecordId, Revision};
use hypertrial_evidence::EvidenceError;
use std::fmt;

/// Why a decision function refused its input.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecisionError {
    /// No record in the network has this identifier.
    UnknownRecord(RecordId),
    /// The record is not a claim.
    NotAClaim(RecordId),
    /// The record is not a claim the carry-over classified as an orphan.
    NotOrphaned(RecordId),
    /// The new revision is the previous network's revision, so carry-over would have no meaning.
    SameRevision(Revision),
    /// A check of the previous network has no facts supplied for it.
    MissingCheckFacts(RecordId),
    /// Facts were supplied for a record that is not a check of the previous network.
    UnknownCheckFacts(RecordId),
    /// A carried-over claim has no identifier for its `succeeds` edge.
    MissingEdgeId(RecordId),
    /// Run facts do not cover exactly the checks or obligations the claim has.
    RunsDoNotMatch(RecordId),
    /// Two runs were supplied for one implementation and one claim.
    DuplicateRun {
        /// The implementation named twice.
        implementation: String,
        /// The claim named twice.
        claim: RecordId,
    },
    /// A record could not be built from its parts, which a valid input does not cause.
    Invalid(InvalidValue),
    /// A record's canonical bytes could not be produced.
    Canonical(String),
    /// The evidence view refused a claim.
    Evidence(EvidenceError),
}

impl fmt::Display for DecisionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownRecord(id) => write!(f, "no record {id} in the network"),
            Self::NotAClaim(id) => write!(f, "record {id} is not a claim"),
            Self::NotOrphaned(id) => write!(f, "claim {id} is not an orphan"),
            Self::SameRevision(revision) => {
                write!(f, "the new revision {revision} is the previous revision")
            }
            Self::MissingCheckFacts(id) => write!(f, "no facts were supplied for check {id}"),
            Self::UnknownCheckFacts(id) => {
                write!(
                    f,
                    "facts were supplied for {id}, which is not a check of the previous network"
                )
            }
            Self::MissingEdgeId(id) => {
                write!(f, "no succeeds edge identifier was supplied for {id}")
            }
            Self::RunsDoNotMatch(id) => write!(
                f,
                "the runs for {id} do not cover exactly its checks or obligations"
            ),
            Self::DuplicateRun {
                implementation,
                claim,
            } => write!(f, "two runs were supplied for {implementation} on {claim}"),
            Self::Invalid(error) => write!(f, "a record could not be built: {error}"),
            Self::Canonical(message) => {
                write!(f, "canonical bytes could not be produced: {message}")
            }
            Self::Evidence(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for DecisionError {}

impl From<EvidenceError> for DecisionError {
    fn from(error: EvidenceError) -> Self {
        Self::Evidence(error)
    }
}

impl From<InvalidValue> for DecisionError {
    fn from(error: InvalidValue) -> Self {
        Self::Invalid(error)
    }
}
