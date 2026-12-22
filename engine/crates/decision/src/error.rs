//! The typed errors of the decision functions. A function returns one of these rather than panicking. A refused match
//! or a non-counting run is not an error: it is a judgement, and it is reported in the output.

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
    /// The record is not an orphan of the carry-over, so it cannot be matched as one.
    NotOrphaned(RecordId),
    /// The network has no revision, because it has no records.
    NoRevision,
    /// The new revision is the previous network's revision.
    SameRevision(Revision),
    /// A fresh build judges one revision, so its recorded and current networks must both be at the same revision. The
    /// networks are shown with `None` when they have no revision.
    NotOneRevision {
        /// The revision of the recorded network.
        recorded: Option<Revision>,
        /// The revision of the current network.
        current: Option<Revision>,
    },
    /// A run names a record that is not a check of the network it is judged against.
    UnknownCheck(RecordId),
    /// A run was made at a revision other than the one it is judged at.
    RunRevision {
        /// The check the run is for.
        check: RecordId,
        /// The revision the run was made at.
        found: Revision,
    },
    /// The revision pair of the facts does not match the networks: the previous network must be at `facts.from` and the
    /// new network at `facts.to`. The networks are shown with `None` when they have no revision.
    RevisionPair {
        /// The `from` and `to` of the facts.
        facts: (Revision, Revision),
        /// The revisions of the previous and the new network.
        networks: (Option<Revision>, Option<Revision>),
    },
    /// A run in the facts disagrees with a result the new network records for the same check at the judged revision. The two
    /// must give the same outcome, control outcome and witness, so the inputs are inconsistent.
    RunDisagrees {
        /// The check.
        check: RecordId,
        /// The recorded result it disagrees with.
        result: RecordId,
    },
    /// Two runs were supplied for one implementation.
    DuplicateRun(String),
    /// A changed check discharges no obligation that its claim derives, in the network the findings are judged against. The
    /// carry-over lists a check as changed only when it discharges one, so this means the network is not the one the
    /// carry-over was made from.
    ChangedCheckWithoutObligation {
        /// The claim whose changed check has no obligation.
        claim: RecordId,
        /// The changed check.
        check: RecordId,
    },
    /// A record could not be built from its parts, which a valid input does not cause.
    Invalid(InvalidValue),
    /// A record's canonical bytes could not be produced.
    Canonical(String),
    /// The evidence view refused its input.
    Evidence(EvidenceError),
}

impl fmt::Display for DecisionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownRecord(id) => write!(f, "no record {id} in the network"),
            Self::NotAClaim(id) => write!(f, "record {id} is not a claim"),
            Self::NotOrphaned(id) => write!(f, "claim {id} is not an orphan"),
            Self::NoRevision => write!(f, "the network has no revision"),
            Self::SameRevision(revision) => {
                write!(f, "the new revision {revision} is the previous revision")
            }
            Self::UnknownCheck(id) => write!(f, "{id} is not a check of the network"),
            Self::NotOneRevision { recorded, current } => write!(
                f,
                "a fresh build judges one revision, but the recorded network is at {} and the current network at {}",
                recorded
                    .as_ref()
                    .map_or("no revision".to_owned(), ToString::to_string),
                current
                    .as_ref()
                    .map_or("no revision".to_owned(), ToString::to_string),
            ),
            Self::RunRevision { check, found } => {
                write!(f, "the run of {check} is at revision {found}")
            }
            Self::RevisionPair { facts, networks } => write!(
                f,
                "the facts are for revisions {} to {}, but the networks are at {} and {}",
                facts.0,
                facts.1,
                networks
                    .0
                    .as_ref()
                    .map_or("no revision".to_owned(), ToString::to_string),
                networks
                    .1
                    .as_ref()
                    .map_or("no revision".to_owned(), ToString::to_string),
            ),
            Self::RunDisagrees { check, result } => write!(
                f,
                "the run of {check} disagrees with the recorded result {result} at the judged revision"
            ),
            Self::DuplicateRun(implementation) => {
                write!(f, "two runs were supplied for {implementation}")
            }
            Self::ChangedCheckWithoutObligation { claim, check } => write!(
                f,
                "check {check} changed for claim {claim}, but it discharges no obligation of that claim"
            ),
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
